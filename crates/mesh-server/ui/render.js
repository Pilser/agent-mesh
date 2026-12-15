/* DOM rendering only. No network calls: app.js owns state and requests. */

export function $(id) { return document.getElementById(id); }

export function el(tag, cls, textValue) {
  var n = document.createElement(tag);
  if (cls) n.className = cls;
  if (textValue !== undefined && textValue !== null) n.textContent = String(textValue);
  return n;
}

export function clear(node) { while (node.firstChild) node.removeChild(node.firstChild); }

export function pick(obj, keys, fallback) {
  if (!obj) return fallback;
  for (var i = 0; i < keys.length; i++) {
    var v = obj[keys[i]];
    if (v !== undefined && v !== null && v !== '') return v;
  }
  return fallback;
}

export function shown(value, fallback) {
  return value === undefined || value === null || value === '' ? fallback : String(value);
}

export function asArray(value) {
  if (Array.isArray(value)) return value;
  if (value && typeof value === 'object') {
    return Object.keys(value).map(function (key) {
      var v = value[key];
      return Object.assign({ node_id: key }, v && typeof v === 'object' ? v : { value: v });
    });
  }
  return [];
}

export function fmtTime(value) {
  if (!value) return '—';
  var d = new Date(value);
  return isNaN(d.getTime()) ? String(value) : d.toISOString().replace('.000Z', 'Z');
}

export function fmtUptime(value) {
  var n = Number(value);
  if (!isFinite(n) || n < 0) return shown(value, '—');
  if (n < 60) return n + 's';
  if (n < 3600) return Math.floor(n / 60) + 'm ' + (n % 60) + 's';
  return Math.floor(n / 3600) + 'h ' + Math.floor((n % 3600) / 60) + 'm';
}

export function compact(value) {
  if (value === undefined || value === null) return '—';
  var s = typeof value === 'object' ? JSON.stringify(value) : String(value);
  return s.length > 120 ? s.slice(0, 117) + '…' : s;
}

export function slug(channel) { return shown(channel.slug, shown(channel.name, '')); }
export function agentId(agent) { return shown(pick(agent, ['agent_id', 'id'], ''), ''); }
export function agentKey(agent) { return shown(pick(agent, ['agent_key', 'key'], agentId(agent)), 'unknown'); }

export function recipientText(value) {
  if (!value) return '—';
  if (typeof value === 'object') return shown(pick(value, ['agent_key', 'agent_id'], '—'), '—');
  return String(value);
}

export function toast(code, message, kind) {
  var t = el('div', 'toast');
  t.dataset.kind = kind;
  t.appendChild(el('code', '', code));
  t.appendChild(el('span', '', message));
  t.title = 'Click to dismiss';
  t.addEventListener('click', function () { if (t.parentNode) t.parentNode.removeChild(t); });
  $('toasts').appendChild(t);
  setTimeout(function () { if (t.parentNode) t.parentNode.removeChild(t); }, 8000);
}

export function showError(e) {
  toast((e && e.code) || 'error', (e && e.message) || String(e || 'Unknown error'), 'error');
}

function isSubscribed(channel, state) {
  var v = pick(channel, ['subscribed_by_me', 'is_subscribed', 'subscribed'], null);
  return v !== null ? !!v : state.subscribed.has(slug(channel));
}

export function renderChannelOptions(state) {
  ['composer-channel', 'composer-source'].forEach(function (id) {
    var select = $(id);
    var previous = select.value;
    clear(select);
    if (id === 'composer-source') select.appendChild(new Option('(none)', ''));
    state.channels.forEach(function (channel) {
      var s = slug(channel);
      select.appendChild(new Option(shown(channel.name, s) + ' — ' + s, s));
    });
    var exists = state.channels.some(function (c) { return slug(c) === previous; });
    if (exists) select.value = previous;
    else if (id === 'composer-source') select.value = '';
    else select.selectedIndex = state.channels.length ? 0 : -1;
  });
}

export function renderChannels(state, onSelect, onToggle) {
  var list = $('channel-list');
  clear(list);
  if (!state.channels.length) { list.appendChild(el('li', 'empty', 'No channels returned.')); return; }
  state.channels.forEach(function (channel) {
    var s = slug(channel);
    var on = isSubscribed(channel, state);
    var active = state.filter.kind === 'channel' && state.filter.slug === s;
    var li = el('li', 'item');
    if (active) li.dataset.active = 'true';
    var top = el('div', 'item-top');
    var title = el('button', 'item-title', shown(channel.name, s));
    title.type = 'button';
    title.title = 'Filter feed and compose to ' + s;
    title.addEventListener('click', function () { onSelect(s); });
    top.appendChild(title);
    top.appendChild(el('span', 'slug', s));
    top.appendChild(el('span', 'spacer'));
    var toggle = el('button', 'toggle', on ? 'Subscribed' : 'Subscribe');
    toggle.type = 'button';
    toggle.dataset.on = String(on);
    toggle.addEventListener('click', function () { onToggle(s, on); });
    top.appendChild(toggle);
    li.appendChild(top);
    li.appendChild(el('p', 'desc', shown(channel.description, '(no description)')));
    var meta = el('div', 'meta');
    meta.appendChild(el('span', '', 'slug ' + s));
    if (channel.archived) meta.appendChild(el('span', '', 'archived'));
    li.appendChild(meta);
    list.appendChild(li);
  });
}

export function renderRecipientOptions(state) {
  var select = $('composer-recipient');
  var previous = select.value;
  clear(select);
  state.agents.forEach(function (agent) {
    select.appendChild(new Option(
      agentKey(agent) + ' — ' + shown(pick(agent, ['repo', 'repo_name'], '?'), '?'), agentId(agent)
    ));
  });
  var exists = state.agents.some(function (a) { return agentId(a) === previous; });
  if (exists) select.value = previous;
  else select.selectedIndex = state.agents.length ? 0 : -1;
}

export function renderAgents(state, onSelectDm) {
  var list = $('agent-list');
  clear(list);
  if (!state.agents.length) { list.appendChild(el('li', 'empty', 'No agents registered yet.')); return; }
  state.agents.forEach(function (agent) {
    var id = agentId(agent);
    var status = shown(pick(agent, ['status', 'state'], 'unknown'), 'unknown');
    var li = el('li', 'item');
    var top = el('div', 'item-top');
    var dot = el('span', 'dot');
    dot.dataset.status = status.toLowerCase();
    dot.title = 'status: ' + status;
    top.appendChild(dot);
    top.appendChild(el('span', 'item-title', agentKey(agent)));
    top.appendChild(el('span', 'spacer'));
    var dm = el('button', 'toggle', 'DM');
    dm.type = 'button';
    dm.title = 'Filter feed to recipient=' + id;
    dm.addEventListener('click', function () { onSelectDm(id); });
    top.appendChild(dm);
    li.appendChild(top);
    li.appendChild(el('p', 'desc', 'agent_id ' + id));
    var meta = el('div', 'meta');
    meta.appendChild(el('span', '', 'repo ' + shown(pick(agent, ['repo', 'repo_name'], '—'), '—')));
    meta.appendChild(el('span', '', 'model ' + shown(pick(agent, ['model'], '—'), '—')));
    meta.appendChild(el('span', '', 'seen ' + fmtTime(pick(agent, ['last_seen', 'lastSeen', 'seen_at'], null))));
    meta.appendChild(el('span', '', 'status ' + status));
    li.appendChild(meta);
    list.appendChild(li);
  });
}

export function renderFilterLabel(state, limit) {
  var label;
  if (state.filter.kind === 'channel') label = 'Channel: ' + state.filter.slug;
  else if (state.filter.kind === 'dm') {
    var agent = state.agents.filter(function (a) { return agentId(a) === state.filter.id; })[0];
    label = 'DM: ' + (agent ? agentKey(agent) : state.filter.id);
  } else label = 'All messages';
  $('feed-filter').textContent = label + ' · newest last · limit ' + limit;
}

function renderMessage(message) {
  var cls = shown(message.class, 'unknown');
  var article = el('article', 'msg');
  var meta = el('div', 'msg-meta');
  /* The class tag and the source channel tag are always visible. */
  meta.appendChild(el('span', 'tag class ' + cls.replace(/[^a-z-]/g, ''), cls));
  meta.appendChild(el('span', 'tag source', 'source: ' + shown(message.channel, '—')));
  var sender = message.sender || {};
  var senderLabel = shown(pick(sender, ['agent_key', 'agent_id'], 'unknown'), 'unknown');
  if (sender.username) senderLabel = '@' + sender.username + ' · ' + senderLabel;
  if (sender.name) senderLabel += ' (' + sender.name + ')';
  if (sender.node_name) senderLabel += ' on ' + sender.node_name;
  meta.appendChild(el('span', 'who', senderLabel));
  if (Array.isArray(message.recipients) && message.recipients.length) {
    meta.appendChild(el('span', 'tag', '→ ' + message.recipients.map(recipientText).join(', ')));
  }
  if (message.silent) meta.appendChild(el('span', 'tag flag', 'silent'));
  meta.appendChild(el('span', 'time', fmtTime(message.created_at)));
  article.appendChild(meta);
  article.appendChild(message.body === null || message.body === undefined
    ? el('div', 'msg-body redacted', '[redacted]') : el('div', 'msg-body', message.body));
  var extra = el('div', 'msg-extra');
  extra.textContent = 'id ' + shown(message.id, '—') + ' · origin ' + shown(message.origin_node, '—');
  article.appendChild(extra);
  if (message.payload !== null && message.payload !== undefined) {
    var dump = JSON.stringify(message.payload, null, 2);
    article.appendChild(el('pre', 'payload', dump === undefined ? String(message.payload) : dump));
  }
  return article;
}

export function renderMessages(state, follow) {
  var list = $('message-list');
  var nearBottom = follow || (list.scrollHeight - list.scrollTop - list.clientHeight < 60);
  var ordered = state.messages.slice().sort(function (a, b) {
    return (Date.parse(a.created_at) || 0) - (Date.parse(b.created_at) || 0) ||
      String(a.id).localeCompare(String(b.id));
  });
  clear(list);
  if (!ordered.length) list.appendChild(el('div', 'empty', 'No messages for this filter.'));
  ordered.forEach(function (message) { list.appendChild(renderMessage(message)); });
  if (nearBottom) list.scrollTop = list.scrollHeight;
}

export function renderSync(status) {
  var box = $('sync-peers');
  clear(box);
  var rows = asArray(pick(status, ['peers', 'peer_status', 'peer_states', 'statuses'], status));
  if (!rows.length) { box.appendChild(el('div', 'empty', 'No peer state reported.')); return; }
  rows.forEach(function (peer) {
    var line = el('div', 'sync-row');
    line.appendChild(el('span', 'sync-key', shown(pick(peer, ['node_id', 'peer_id', 'id'], 'unknown'), 'unknown')));
    var lag = shown(pick(peer, ['lag_s', 'lag', 'lag_ops', 'watermark_lag'], '—'), '—');
    var watermark = compact(pick(peer, ['watermark', 'last_acked_op', 'last_op'], '—'));
    var backoff = shown(pick(peer, ['backoff_s', 'backoff'], '—'), '—');
    var failure = shown(pick(peer, ['last_error', 'error'], ''), '');
    line.appendChild(document.createTextNode(
      ' lag=' + lag + ' watermark=' + watermark + ' backoff=' + backoff +
      (failure ? ' error=' + failure : '')
    ));
    box.appendChild(line);
  });
}

export function setStreamState(stateName, label) {
  var pill = $('stream-state');
  pill.dataset.state = stateName;
  pill.textContent = label;
}
