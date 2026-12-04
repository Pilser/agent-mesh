/* Same-origin transport only. Routes are literal paths from docs/contracts/api.md. */
/* No DOM here: the UI token lives in sessionStorage, never in source or HTML. */

var TOKEN_KEY = 'mesh-ui-token';
var source = null;

export function getToken() {
  try { return sessionStorage.getItem(TOKEN_KEY) || ''; } catch (e) { return ''; }
}

export function setToken(value) {
  try {
    if (value) sessionStorage.setItem(TOKEN_KEY, value);
    else sessionStorage.removeItem(TOKEN_KEY);
  } catch (e) { /* storage unavailable: token is not persisted */ }
}

export function api(path, options) {
  var opts = options || {};
  var headers = { Accept: 'application/json' };
  if (opts.body !== undefined) headers['Content-Type'] = 'application/json';
  var token = getToken();
  if (token) headers.Authorization = 'Bearer ' + token;
  return fetch(path, {
    method: opts.method || 'GET',
    headers: headers,
    body: opts.body,
    credentials: 'same-origin'
  }).then(function (response) {
    return response.text().then(function (raw) {
      var data = null;
      if (raw) { try { data = JSON.parse(raw); } catch (e) { /* non-JSON response */ } }
      if (!response.ok) {
        var refusal = (data && data.error) || {};
        throw {
          code: refusal.code || 'http_' + response.status,
          message: refusal.message || 'Request failed with status ' + response.status
        };
      }
      return data;
    });
  }, function (networkError) {
    throw { code: 'network', message: 'Cannot reach the local API: ' + networkError.message };
  });
}

/* GET /api/stream — EventSource cannot set Authorization headers; the token
   is attached to the fetch calls above, and same-origin cookies are sent. */
export function startStream(handlers) {
  closeStream();
  source = new EventSource('/api/stream');
  source.addEventListener('message', function (event) {
    var message;
    try { message = JSON.parse(event.data); } catch (e) { return; }
    handlers.onMessage(message);
  });
  source.onopen = function () { handlers.onOpen(); };
  source.onerror = function () { handlers.onError(); };
}

export function closeStream() {
  if (source) { source.close(); source = null; }
}
