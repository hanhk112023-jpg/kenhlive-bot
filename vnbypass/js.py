"""In-page JavaScript.

Everything here runs inside the vnbypass.com origin, so the browser's own
cookies, TLS session, and Cloudflare Turnstile state are already attached.
That is the whole point: no header replay, no cookie jar, no UA spoofing.

The site's signing scheme (verified byte-for-byte against the captured HAR):

    envelope = base64url(JSON({url, turnstileToken, captchaV3Token}))
    X-Web-Sig = hex(HMAC-SHA256(key=challenge.token, msg=envelope))

`challenge.token` is issued per request and single-use, so the signature can
only be produced by someone who just fetched a fresh challenge.
"""
from __future__ import annotations

# Runs before any page script. The site stores the Turnstile response in
# window.__turnstileToken; we mirror every assignment into a DOM attribute so
# Python can read it without needing main-world evaluation.
TURNSTILE_MIRROR = """
(() => {
  let current = '';
  const mirror = (value) => {
    const el = document.documentElement;
    if (el) el.setAttribute('data-ts-token', value);
  };
  try {
    Object.defineProperty(window, '__turnstileToken', {
      configurable: true,
      get() { return current; },
      set(value) { current = String(value || ''); mirror(current); },
    });
  } catch (e) { /* already defined by a previous injection */ }
})();
"""

# NOTE: a DOM-level popunder blocker (patching Node.prototype.appendChild to
# drop the ad script tag) was tried and removed. Cloudflare's challenge code is
# obfuscated and checks whether the built-in methods it uses still report
# "[native code]"; a patched appendChild is a tampering signal on its own, and
# the challenge frame inherits the patch. Blocking the ad hosts at the network
# layer is enough: the script never loads, so it never runs and never
# navigates the top frame away.


# Render the Turnstile widget ourselves.
#
# Two modes, and which one runs is a measured difference, not a preference.
#
# "own" (the default, and what produced real tokens): wait for api.js to be
# ready, wipe whatever the page left in the host, and render a fresh widget
# with our own callbacks. The page renders a widget too, and that one produces
# no token: the widget is created but its iframe never completes. Measured on
# the runner, our render yielded tokens of 645 and 666 chars; the page's widget
# yielded none, in every run.
#
# "safe": never touch a widget that already exists. This was tried first, on
# the theory that a second render for the same sitekey produces an empty
# container. That is true, but the page's own widget is equally empty of
# tokens, so "safe" only guaranteed no token at all.
#
# The site's own render is left in place either way: our widget goes into the
# same host, and the callbacks are the page's window.onVnbypassTurnstileSuccess
# as well as ours, so the page stays consistent with the token we got.
RENDER = """
async (opts) => {
  const setToken = (value) => document.documentElement.setAttribute('data-ts-token', value || '');
  const setError = (value) => document.documentElement.setAttribute('data-ts-error', value == null ? '' : String(value));
  const mode = (opts && opts.mode) || 'own';
  setError('');

  let key = String(window.__TURNSTILE_SITE_KEY__ || '').trim();
  if (!key || key.indexOf('%%') === 0) {
    try {
      const res = await fetch('/api/web/challenge', {cache: 'no-store'});
      const data = await res.json();
      key = (data && data.siteKey) || '';
    } catch (e) { /* fall through to the no-sitekey verdict */ }
  }
  if (!key) return {ok: false, reason: 'no-sitekey'};

  const apiReady = () => window.turnstile && typeof window.turnstile.render === 'function';
  const host = document.getElementById('turnstileWidget');
  const hasWidget = host && (
    host.dataset.rendered === '1' ||
    host.querySelector('input[name="cf-turnstile-response"]') !== null ||
    host.querySelector('iframe') !== null
  );
  if (mode === 'safe' && hasWidget) {
    return {ok: true, reason: 'existing', ready: apiReady()};
  }

  if (!apiReady()) {
    await new Promise((resolve) => {
      const existing = document.querySelector('script[src*="turnstile/v0/api.js"]');
      const done = () => resolve();
      if (existing) {
        existing.addEventListener('load', done, {once: true});
        existing.addEventListener('error', done, {once: true});
        setTimeout(done, 12000);
        return;
      }
      const script = document.createElement('script');
      script.src = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';
      script.async = true;
      script.addEventListener('load', done, {once: true});
      script.addEventListener('error', done, {once: true});
      document.head.appendChild(script);
      setTimeout(done, 12000);
    });
  }
  if (!apiReady()) return {ok: false, reason: 'api-missing'};

  let container = host;
  if (!container) {
    container = document.createElement('div');
    container.id = 'turnstileWidget';
    document.body.appendChild(container);
  }
  if (mode === 'own') {
    container.innerHTML = '';
    delete container.dataset.rendered;
  }
  const succeed = (token) => {
    setToken(token);
    try {
      if (typeof window.onVnbypassTurnstileSuccess === 'function') {
        window.onVnbypassTurnstileSuccess(token);
      }
    } catch (e) { /* the page's handler is best effort */ }
  };
  try {
    window.__vnWidgetId = window.turnstile.render(container, {
      sitekey: key,
      theme: 'dark',
      callback: (token) => succeed(token),
      'expired-callback': () => { setToken(''); },
      'error-callback': (code) => { setError(code); setToken(''); },
    });
  } catch (err) {
    return {ok: false, reason: 'render-failed', detail: String(err && err.message || err)};
  }
  if (mode === 'own') {
    // Claim the host so the page does not render over our widget. The page's
    // own renderTurnstile() returns early when dataset.rendered === '1', and
    // its __onTurnstileApiReady fires whenever api.js finishes loading, which
    // can be after our render. When it does, the page's second render for the
    // same sitekey replaces the host with an empty container: the widget is
    // left with no iframe and no token. Measured on the runner, the runs that
    // failed had exactly that shape (data-rendered="1" and an empty value).
    container.dataset.rendered = '1';
  }
  return {ok: true, reason: 'rendered', key: key};
}
"""


# reCAPTCHA v3: resolve the site key from the render= parameter the page already
# shipped, so a key rotation does not need a code change. Injected as a <script>
# element because that is guaranteed to run in the main world.
V3_TOKEN = """
() => {
  const el = document.querySelector('script[src*="recaptcha/api.js"][src*="render="]');
  const m = el ? /[?&]render=([^&"']+)/.exec(el.getAttribute('src') || '') : null;
  const key = m ? decodeURIComponent(m[1]) : '';
  const done = (t) => document.documentElement.setAttribute('data-v3-token', t || '');
  document.documentElement.setAttribute('data-v3-token', '');
  if (!key) { done(''); return; }
  const script = document.createElement('script');
  script.textContent = `(function(){
    var key = ${JSON.stringify(key)};
    function done(t){ document.documentElement.setAttribute('data-v3-token', t || ''); }
    function go(){
      try {
        window.grecaptcha.execute(key, {action: 'bypass'}).then(done).catch(function(){ done(''); });
      } catch (e) { done(''); }
    }
    var start = Date.now();
    (function wait(){
      if (window.grecaptcha && typeof window.grecaptcha.ready === 'function') {
        window.grecaptcha.ready(go);
        return;
      }
      if (Date.now() - start > 8000) { done(''); return; }
      setTimeout(wait, 100);
    })();
  })();`;
  document.head.appendChild(script);
  script.remove();
}
"""

# Fallback read: Turnstile writes the response into a hidden input inside the
# widget container. Used when the mirror attribute is empty.
TURNSTILE_INPUT = """
() => {
  const input = document.querySelector('input[name="cf-turnstile-response"]');
  return input && input.value ? String(input.value) : '';
}
"""

# GET /api/web/challenge -> envelope + HMAC -> POST /api/web/bypass
SUBMIT = """
async (payload) => {
  const b64url = (text) => {
    const bytes = new TextEncoder().encode(text);
    let binary = '';
    for (const b of bytes) binary += String.fromCharCode(b);
    return btoa(binary).replace(/\\+/g, '-').replace(/\\//g, '_').replace(/=+$/, '');
  };
  const challengeRes = await fetch('/api/web/challenge', {cache: 'no-store'});
  const challenge = await challengeRes.json().catch(() => null);
  if (!challengeRes.ok || !challenge || !challenge.nonce || !challenge.ts || !challenge.token) {
    return {stage: 'challenge', http: challengeRes.status, data: challenge};
  }
  const envelope = b64url(JSON.stringify({
    url: payload.url,
    turnstileToken: payload.turnstileToken,
    captchaV3Token: payload.captchaV3Token,
  }));
  const encoder = new TextEncoder();
  const key = await crypto.subtle.importKey(
    'raw', encoder.encode(challenge.token), {name: 'HMAC', hash: 'SHA-256'}, false, ['sign']
  );
  const signature = await crypto.subtle.sign('HMAC', key, encoder.encode(envelope));
  const sigHex = Array.from(new Uint8Array(signature))
    .map((b) => b.toString(16).padStart(2, '0')).join('');
  const res = await fetch('/api/web/bypass', {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      'X-Web-Nonce': challenge.nonce,
      'X-Web-Ts': String(challenge.ts),
      'X-Web-Token': challenge.token,
      'X-Web-Sig': sigHex,
    },
    body: JSON.stringify({e: envelope}),
  });
  const data = await res.json().catch(() => null);
  return {stage: 'submit', http: res.status, data: data};
}
"""

POLL = """
async (payload) => {
  const url = '/api/web/bypass/job/' + encodeURIComponent(payload.jobId)
            + '?token=' + encodeURIComponent(payload.token);
  const res = await fetch(url, {cache: 'no-store'});
  const data = await res.json().catch(() => null);
  return {http: res.status, data: data};
}
"""

ANSWER = """
async (payload) => {
  const url = '/api/web/bypass/job/' + encodeURIComponent(payload.jobId)
            + '/answer?token=' + encodeURIComponent(payload.token);
  const res = await fetch(url, {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(payload.body || {}),
  });
  const data = await res.json().catch(() => null);
  return {http: res.status, ok: res.ok, data: data};
}
"""

# One probe for the whole page state, used to diagnose a stuck Turnstile.
STATE = """
() => {
  const widget = document.getElementById('turnstileWidget');
  const frames = Array.from(document.querySelectorAll('iframe'))
    .map((f) => f.getAttribute('src') || '')
    .filter((src) => src.includes('challenges.cloudflare.com'));
  const fallback = document.getElementById('captchaFallback');
  const fallbackText = fallback && !fallback.hidden
    ? String((document.getElementById('captchaFallbackMsg') || {}).textContent || '').trim()
    : '';
  return {
    token: document.documentElement.getAttribute('data-ts-token') || '',
    error: document.documentElement.getAttribute('data-ts-error') || '',
    widgetChildren: widget ? widget.children.length : -1,
    turnstileFrames: frames.length,
    ready: typeof window.turnstile !== 'undefined',
    script: Boolean(document.getElementById('cfTurnstileScript')),
    fallback: fallbackText.slice(0, 160),
    visible: document.visibilityState,
    focused: document.hasFocus(),
    iframes: Array.from(document.querySelectorAll('iframe')).map((f) => (f.getAttribute('src') || '').slice(0, 80)),
  };
}
"""
