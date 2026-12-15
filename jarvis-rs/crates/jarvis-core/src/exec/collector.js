// In-page element collector for the Rust CDP backend.
// Defines window.__jarvisCollect (plain entries), __jarvisNodes (entries with
// DOM nodes), __jarvisIndex, and __jarvisDescribe. The Rust side calls these
// over Runtime.evaluate; DOM nodes are never serialized to JSON.
(() => {
  if (window.__jarvisCollect) return;

  function visible(el) {
    if (!el || !el.isConnected) return false;
    const r = el.getBoundingClientRect();
    if (r.width === 0 && r.height === 0 &&
        el.tagName !== 'INPUT' && el.tagName !== 'TEXTAREA') return false;
    const cs = getComputedStyle(el);
    if (!cs) return false;
    if (cs.visibility === 'hidden' || cs.display === 'none' || cs.opacity === '0') return false;
    return true;
  }

  function role(el) {
    const explicit = el.getAttribute && (el.getAttribute('role') || el.getAttribute('aria-role'));
    if (explicit) return explicit;
    const tag = el.tagName.toLowerCase();
    if (tag === 'a') return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'input') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'hidden') return null;
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'submit' || t === 'button' || t === 'reset') return 'button';
      if (t === 'range' || t === 'color' || t === 'file' ||
          t === 'date' || t === 'time' || t === 'datetime-local') return t;
      return 'textbox';
    }
    if (tag === 'textarea') return 'textbox';
    if (tag === 'select') return 'combobox';
    if (el.isContentEditable) return 'textbox';
    return null;
  }

  function label(el) {
    const aria = el.getAttribute && (el.getAttribute('aria-label') || el.getAttribute('aria-labelledby'));
    if (aria) {
      const ids = (el.getAttribute('aria-labelledby') || '').split(/\s+/).filter(Boolean);
      const labelled = ids.map(id => {
        const n = document.getElementById(id);
        return n ? n.textContent : '';
      }).join(' ').trim();
      if (labelled) return labelled;
      return aria.trim();
    }
    if (el.labels && el.labels.length) {
      const t = el.labels[0].textContent.trim();
      if (t) return t;
    }
    const title = el.getAttribute && el.getAttribute('title');
    if (title) return title.trim();
    const ph = el.getAttribute && el.getAttribute('placeholder');
    if (ph) return ph.trim();
    const tag = el.tagName.toLowerCase();
    if (tag === 'input' || tag === 'textarea' || tag === 'select') {
      const n = el.getAttribute('name');
      if (n) return n.trim();
      const id = el.getAttribute('id');
      if (id) {
        const l = document.querySelector(`label[for="${CSS.escape(id)}"]`);
        if (l) return l.textContent.trim();
      }
    }
    if (tag === 'a' || tag === 'button' || tag === 'input') {
      const txt = (el.innerText || el.value || '').trim().replace(/\s+/g, ' ').slice(0, 160);
      if (txt) return txt;
    }
    return '';
  }

  function text(el) {
    if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') return el.value || '';
    if (el.tagName === 'SELECT') {
      return el.selectedOptions && el.selectedOptions[0] ? el.selectedOptions[0].textContent : '';
    }
    if (el.isContentEditable) return el.innerText || el.textContent || '';
    return (el.innerText || el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 200);
  }

  function describe(el, index) {
    return {
      index,
      tag: el.tagName.toLowerCase(),
      role: role(el),
      name: label(el),
      value: text(el),
      type: (el.getAttribute && (el.getAttribute('type') || '')) || '',
      id: (el.getAttribute && el.getAttribute('id')) || '',
      placeholder: (el.getAttribute && el.getAttribute('placeholder')) || '',
      text: text(el),
      href: el.tagName === 'A' ? (el.getAttribute('href') || '') : ''
    };
  }

  function collect(withEl) {
    const out = [];
    const seen = new Set();
    const add = (el) => {
      if (!el || seen.has(el)) return;
      const r = role(el);
      if (!r || !visible(el)) return;
      seen.add(el);
      const d = describe(el, out.length);
      if (withEl) d.el = el;
      out.push(d);
    };
    const sel = 'a[href],button,input,textarea,select,' +
      '[contenteditable=""],[contenteditable="true"],[role="button"],[role="link"],' +
      '[role="textbox"],[role="checkbox"],[role="radio"],[role="combobox"],[role="switch"],' +
      '[role="tab"],[role="menuitem"],[role="slider"]';
    document.querySelectorAll(sel).forEach(add);
    return out;
  }

  window.__jarvisCollect = function () { return collect(false); };
  window.__jarvisNodes = function () { return collect(true); };
  window.__jarvisIndex = function (el) {
    const nodes = window.__jarvisNodes();
    for (let i = 0; i < nodes.length; i++) if (nodes[i].el === el) return i;
    return -1;
  };
  window.__jarvisDescribe = function (el) {
    if (!el) return null;
    const i = window.__jarvisIndex(el);
    if (i >= 0) {
      const d = window.__jarvisNodes()[i];
      const copy = {};
      for (const k of Object.keys(d)) if (k !== 'el') copy[k] = d[k];
      return copy;
    }
    return describe(el, -1);
  };
})();