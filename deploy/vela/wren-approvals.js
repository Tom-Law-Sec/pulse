
// 8) Wren approvals (2026-12-17, D51): pending root plans from pulse-hub's Vela listener, with
// Approve / Deny and the emergency stop. Owner session only (the hub checks it with Open WebUI).
// Everything Wren wrote is shown with textContent, never as HTML.
(function () {
  'use strict';
  if (window.__wrenApprovals) return; window.__wrenApprovals = 1;
  var box = null, list = null, stopBtn = null, stopOn = null, busy = {};
  function tok() { try { return localStorage.token || ''; } catch (e) { return ''; } }
  function api(path, body) {
    var o = { headers: { Authorization: 'Bearer ' + tok() } };
    if (body) { o.method = 'POST'; o.headers['Content-Type'] = 'application/json'; o.body = JSON.stringify(body); }
    return fetch(path, o).then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); });
  }
  function el(tag, cls, text) { var e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; }
  function css() {
    var s = el('style'); s.textContent =
      '#wren-appr{position:fixed;right:16px;bottom:16px;z-index:9999;width:min(420px,calc(100vw - 32px));max-height:60vh;overflow:auto;' +
      'background:var(--surface-1,#1c1b1a);color:var(--text-1,#eee);border:1px solid var(--border,#444);border-radius:12px;padding:12px;font-size:14px;box-shadow:0 8px 30px rgba(0,0,0,.35)}' +
      '#wren-appr h3{margin:0 0 8px;font-size:15px;display:flex;justify-content:space-between;align-items:center}' +
      '#wren-appr .wa-card{border-top:1px solid var(--border,#444);padding:8px 0}' +
      '#wren-appr pre{white-space:pre-wrap;word-break:break-word;background:rgba(0,0,0,.25);padding:6px;border-radius:6px;margin:4px 0;font-size:12px}' +
      '#wren-appr .wa-root{color:#e5534b;font-size:12px}#wren-appr .wa-risk{font-size:12px;opacity:.8}' +
      '#wren-appr button{margin-right:6px;padding:4px 10px;border-radius:6px;border:1px solid var(--border,#555);background:transparent;color:inherit;cursor:pointer}' +
      '#wren-appr button.wa-ok{background:#2f6f3e;border-color:#2f6f3e}#wren-appr button.wa-stop-on{background:#8a2a2a}';
    document.head.appendChild(s);
  }
  function ensure() {
    if (box) return;
    css();
    box = el('div'); box.id = 'wren-appr';
    var h = el('h3', null, 'Wren needs approval');
    stopBtn = el('button', null, 'Emergency stop');
    stopBtn.onclick = function () {
      if (stopOn === null && !confirm('Stop state unknown. Turn the emergency stop ON?')) return;
      var want = stopOn !== true;
      api('/v1/ops/stop', { on: want }).then(function (r) { stopOn = !!r.on; paintStop(); }, function () { alert('Could not reach the hub'); });
    };
    h.appendChild(stopBtn); box.appendChild(h);
    list = el('div'); box.appendChild(list);
    document.body.appendChild(box);
  }
  function paintStop() { if (!stopBtn) return; stopBtn.textContent = stopOn ? 'Stop is ON (tap to clear)' : 'Emergency stop'; stopBtn.className = stopOn ? 'wa-stop-on' : ''; }
  function answer(id, choice) {
    if (busy[id]) return; busy[id] = 1;
    api('/v1/approvals/' + encodeURIComponent(id) + '/answer', { choice: choice }).then(function (c) {
      if (c && c.state && c.state !== 'pending') poll();
    }, function () { alert('Could not send your answer'); }).then(function () { delete busy[id]; });
  }
  function render(cards) {
    if (!cards.length) { if (box) { box.remove(); box = null; } return; }
    ensure(); list.textContent = '';
    cards.forEach(function (c) {
      var d = el('div', 'wa-card');
      d.appendChild(el('div', null, c.summary || ''));
      d.appendChild(el('div', 'wa-risk', (c.risk ? c.risk + ' risk' : c.kind) + (c.host ? ' · ' + c.host : '')));
      (c.steps || []).forEach(function (s, i) {
        var flag = c.shell_steps && c.shell_steps.length === c.steps.length ? c.shell_steps[i] : true;
        if (flag) d.appendChild(el('div', 'wa-root', c.kind === 'plan' ? 'runs as root, unrestricted' : "runs in Wren's sandbox, unrestricted"));
        d.appendChild(el('pre', null, s));
      });
      if (c.undo) d.appendChild(el('div', 'wa-risk', 'Undo: ' + c.undo));
      var ok = el('button', 'wa-ok', 'Approve'), no = el('button', null, 'Deny');
      ok.onclick = function () { answer(c.id, 'approve'); };
      no.onclick = function () { answer(c.id, 'deny'); };
      if (c.kind === 'hermes_clarify') { ok.disabled = true; ok.title = 'Answer this in Pulse'; }
      d.appendChild(ok); d.appendChild(no); list.appendChild(d);
    });
    paintStop();
  }
  function poll() {
    if (!tok()) return;
    api('/v1/chat/log?after=0').then(function (entries) {
      var seen = {}, cards = [];
      entries.forEach(function (e) { if (e.card) seen[e.card.id] = e.card; });
      Object.keys(seen).forEach(function (k) { if (seen[k].state === 'pending') cards.push(seen[k]); });
      render(cards);
    }, function () {});
    api('/v1/ops/stop').then(function (r) { stopOn = !!r.on; paintStop(); }, function () { stopOn = null; paintStop(); });
  }
  setInterval(poll, 15000); setTimeout(poll, 2000);
})();
