/* State, request orchestration and event wiring. Rendering lives in render.js. */
import { api, getToken, setToken, startStream } from './api.js';
import {
  $, pick, shown, asArray, fmtUptime, toast, showError,
  renderChannelOptions, renderChannels, renderRecipientOptions, renderAgents,
  renderFilterLabel, renderMessages, renderSync, setStreamState
} from './render.js';

var MESSAGE_LIMIT = 200;
var HINTS = {
  dm: 'Recipient required. The send carries recipient=agent_id.',
  channel: 'Posts to every current subscriber of the selected channel.',
  broadcast: 'Reaches every agent in the mesh. Confirmation required.',
  notification: 'Requires a JSON payload object. No target: this notifies all.'
};
var state = {
  channels: [], agents: [], messages: [], subscribed: new Set(),
  channelQuery: '', filter: { kind: 'all' }, streamWasDown: false
};

function matches(m) {
  if (!m) return false;
  if (state.filter.kind === 'channel') return m.channel === state.filter.slug;
  if (state.filter.kind === 'dm') return m.recipient === state.filter.id;
  return true;
}

/* ---- Channels: GET /api/channels, POST …/<slug>/subscribe | /unsubscribe ---- */

function loadChannels(query) {
  state.channelQuery = query || '';
  var path = '/api/channels' + (state.channelQuery ? '?q=' + encodeURIComponent(state.channelQuery) : '');
  return api(path).then(function (data) {
    state.channels = asArray(data && (data.channels || data));
    $('channel-count').textContent = String(state.channels.length);
    renderChannels(state, selectChannel, toggleSubscription);
    renderChannelOptions(state);
  }).catch(showError);
}

function toggleSubscription(slugValue, currentlyOn) {
  var action = currentlyOn ? 'unsubscribe' : 'subscribe';
  api('/api/channels/' + encodeURIComponent(slugValue) + '/' + action, { method: 'POST' })
    .then(function () {
      if (currentlyOn) state.subscribed.delete(slugValue);
      else state.subscribed.add(slugValue);
      renderChannels(state, selectChannel, toggleSubscription);
      toast(action, slugValue, 'info');
    }).catch(showError);
}

/* ---- Agents: GET /api/agents (also feeds the DM picker) ---- */

function loadAgents() {
  return api('/api/agents').then(function (data) {
    state.agents = asArray(data && (data.agents || data));
    $('agent-count').textContent = String(state.agents.length);
    renderAgents(state, selectDm);
    renderRecipientOptions(state);
  }).catch(showError);
}

/* ---- Feed: GET /api/messages, live via GET /api/stream ---- */

function upsert(message) {
  if (!message || !message.id) return;
  for (var i = 0; i < state.messages.length; i++) {
    if (state.messages[i].id === message.id) { state.messages[i] = message; return; }
  }
  state.messages.push(message);
}

function loadMessages() {
  var query = new URLSearchParams();
  if (state.filter.kind === 'channel') query.set('channel', state.filter.slug);
  if (state.filter.kind === 'dm') query.set('recipient', state.filter.id);
  query.set('limit', String(MESSAGE_LIMIT));
  return api('/api/messages?' + query.toString()).then(function (data) {
    state.messages = asArray(data && (data.messages || data)).filter(matches);
    renderFilterLabel(state, MESSAGE_LIMIT);
    renderMessages(state, false);
  }).catch(showError);
}

function selectChannel(s) {
  state.filter = { kind: 'channel', slug: s };
  $('composer-class').value = 'channel';
  updateComposerFields();
  if ($('composer-channel').value !== s) $('composer-channel').value = s;
  renderChannels(state, selectChannel, toggleSubscription);
  loadMessages();
}

function selectDm(id) {
  state.filter = { kind: 'dm', id: id };
  $('composer-class').value = 'dm';
  updateComposerFields();
  if ($('composer-recipient').value !== id) $('composer-recipient').value = id;
  loadMessages();
}

function showAll() {
  state.filter = { kind: 'all' };
  renderFilterLabel(state, MESSAGE_LIMIT);
  renderChannels(state, selectChannel, toggleSubscription);
  loadMessages();
}

function startFeed() {
  startStream({
    onMessage: function (message) {
      if (matches(message)) { upsert(message); renderMessages(state, true); }
    },
    onOpen: function () {
      setStreamState('live', 'stream: live');
      if (state.streamWasDown) {
        state.streamWasDown = false;
        loadMessages(); /* backfill: the stream has no replay */
      }
    },
    onError: function () {
      state.streamWasDown = true;
      setStreamState('reconnecting', 'stream: reconnecting');
    }
  });
}

/* ---- Composer: POST /api/messages ---- */

function updateComposerFields() {
  var cls = $('composer-class').value;
  $('target-field').hidden = cls === 'broadcast' || cls === 'notification';
  $('composer-channel').hidden = cls !== 'channel';
  $('composer-recipient').hidden = cls !== 'dm';
  $('target-label').textContent = cls === 'dm' ? 'Recipient' : 'Channel';
  $('source-field').hidden = cls === 'channel';
  $('composer-hint').textContent = HINTS[cls] || '';
}

function sendMessage(event) {
  event.preventDefault();
  var cls = $('composer-class').value;
  var body = $('composer-body').value;
  var payloadText = $('composer-payload').value.trim();
  var payload;
  if (!body) { showError({ code: 'invalid_target', message: 'Body is required.' }); return; }
  if (payloadText) {
    try { payload = JSON.parse(payloadText); } catch (e) {
      showError({ code: 'invalid_payload', message: 'Payload must be valid JSON: ' + e.message });
      return;
    }
    if (payload === null || typeof payload !== 'object' || Array.isArray(payload)) {
      showError({ code: 'invalid_payload', message: 'Payload must be a JSON object.' });
      return;
    }
  }
  if (cls === 'notification' && !payloadText) {
    showError({ code: 'missing_payload', message: 'A notification requires a JSON payload object.' });
    return;
  }
  /* Only client-set envelope fields. Never id/sender/created_at/origin_node. */
  var out = { class: cls, body: body, silent: $('composer-silent').checked };
  if (cls === 'channel') {
    var channel = $('composer-channel').value;
    if (!channel) { showError({ code: 'invalid_target', message: 'Select a channel.' }); return; }
    out.channel = channel;
  } else if (cls === 'dm') {
    var recipient = $('composer-recipient').value;
    if (!recipient) { showError({ code: 'invalid_target', message: 'Select a recipient agent.' }); return; }
    out.recipient = recipient;
  }
  if (cls !== 'channel' && payloadText) out.payload = payload;
  var sourceTag = $('composer-source').value;
  if (cls !== 'channel' && sourceTag) out.channel = sourceTag;
  if (cls === 'broadcast' &&
      !window.confirm('Broadcast to every agent in the mesh? This reaches all agents.')) return;

  var button = $('send-button');
  button.disabled = true;
  api('/api/messages', { method: 'POST', body: JSON.stringify(out) }).then(function () {
    /* No optimistic rendering: re-read to get the server's created_at. */
    $('composer-body').value = '';
    $('composer-payload').value = '';
    $('composer-silent').checked = false;
    return loadMessages().then(function () { toast('sent', cls + ' message delivered to the mesh.', 'info'); });
  }).catch(showError).then(function () { button.disabled = false; });
}

/* ---- Health: GET /api/health, GET /api/sync/status ---- */

function refreshHealth() {
  return api('/api/health').then(function (health) {
    var status = shown(pick(health, ['status'], 'unknown'), 'unknown');
    var badge = $('health-status');
    badge.textContent = 'health: ' + status;
    badge.dataset.state = status === 'ok' || status === 'healthy' ? 'ok' : 'bad';
    $('health-node').textContent = 'node: ' + shown(pick(health, ['node_id'], '—'), '—');
    $('health-version').textContent = 'version: ' + shown(pick(health, ['version'], '—'), '—');
    $('health-peers').textContent = 'peers: ' + shown(pick(health, ['peers', 'peer_count'], '—'), '—');
    $('health-uptime').textContent = 'uptime: ' + fmtUptime(pick(health, ['uptime_s'], '—'));
  }).catch(function () {
    $('health-status').textContent = 'health: unreachable';
    $('health-status').dataset.state = 'bad';
  }).then(function () {
    return api('/api/sync/status').then(renderSync).catch(function (e) {
      $('sync-peers').textContent = 'sync status unavailable: ' + ((e && e.message) || e);
    });
  });
}

/* ---- Boot ---- */

function refreshAll() {
  loadChannels(state.channelQuery);
  loadAgents();
  loadMessages();
  refreshHealth();
}

function bind() {
  $('refresh-all').addEventListener('click', refreshAll);
  $('reload-messages').addEventListener('click', function () { loadMessages(); });
  $('clear-filter').addEventListener('click', showAll);
  $('channel-search').addEventListener('input', function (e) { loadChannels(e.target.value); });
  $('composer-class').addEventListener('change', updateComposerFields);
  $('composer-form').addEventListener('submit', sendMessage);
  $('ui-token').value = getToken();
  $('ui-token').addEventListener('input', function (e) { setToken(e.target.value.trim()); });
}

function boot() {
  bind();
  updateComposerFields();
  renderFilterLabel(state, MESSAGE_LIMIT);
  refreshAll();
  startFeed();
  setInterval(refreshHealth, 15000);
}

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
else boot();
