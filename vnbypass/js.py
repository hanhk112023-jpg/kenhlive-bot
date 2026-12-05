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

# Stop the popunder before it loads.
#
# The page arms a popunder on the first real click and loads a script from an
# ad host, which then navigates the top frame away from vnbypass.com. The
# Turnstile widget lives in that top frame, so the widget is destroyed and the
# failure reads as a broken captcha. Clicking the checkbox with a real mouse
# is exactly such a click, so the bot triggers the very thing it must avoid.
#
# Blocking the ad script at the network layer is not enough on its own: the
# script tag is appended and the request is issued before the abort lands, and
# the navigation it causes can still fire. Removing the script element right
# after it is added stops it from ever executing.
BLOCK_POPUNDER = """
(() => {
  const AD_HOSTS = ['abscloud.org', 'bauval.org', 'araplhn.org', 'robuxvien.org', 'nckxsolver.com'];
  const isAd = (url) => {
    try {
      const host = new URL(String(url || ''), location.href).hostname.toLowerCase();
      return AD_HOSTS.some((ad) => host === ad || host.endsWith('.' + ad));
    } catch (e) {
      return false;
    }
  };
  const isAdNode = (node) => {
    try {
      if (!node || node.tagName !== 'SCRIPT') return false;
      const url = node.getAttribute && node.getAttribute('src');
      return !!url && isAd(url);
    } catch (e) {
      return false;
    }
  };
  try {
    // Patch the insertion points so an ad script is refused synchronously,
    // before the browser can fetch or run it. A MutationObserver would be too
    // late: the callback runs in a microtask, and the script tag may already
    // be loading by then.
    const nativeAppend = Node.prototype.appendChild;
    const nativeInsert = Node.prototype.insertBefore;
    Node.prototype.appendChild = function (node) {
      if (isAdNode(node)) return node;
      return nativeAppend.call(this, node);
    };
    Node.prototype.insertBefore = function (node, ref) {
      if (isAdNode(node)) return node;
      return nativeInsert.call(this, node, ref);
    };
    const nativeAppendTo = Element.prototype.append;
    Element.prototype.append = function (...nodes) {
      if (nodes.some(isAdNode)) return;
      return nativeAppendTo.apply(this, nodes);
    };
    // Belt and braces for anything already in the DOM.
    const observer = new MutationObserver((records) => {
      for (const record of records) {
        for (const node of record.addedNodes) {
          if (isAdNode(node)) {
            try { node.remove(); } catch (e) { /* ignore */ }
          }
        }
      }
    });
    const start = () => {
      observer.observe(document.documentElement, { childList: true, subtree: true });
      for (const node of document.querySelectorAll('script[src]')) {
        if (isAdNode(node)) {
          try { node.remove(); } catch (e) { /* ignore */ }
        }
      }
    };
    if (document.documentElement) start();
    else document.addEventListener('DOMContentLoaded', start, { once: true });
  } catch (e) { /* ignore */ }
})();
"""

# Load Turnstile ourselves and render the widget into #turnstileWidget.
#
# Strictly non-destructive: the page renders its own widget on load and that is
# the one that works, so an existing widget is left alone. Wiping the host and
# calling turnstile.render() a second time for the same sitekey produces a
# container with no iframe and no token, and the page's own onload has already
# fired by then, so nothing ever recovers it. Our render is only a fallback for
# a host that is still empty.
RENDER = """
async () => {
  const setError = (value) => document.documentElement.setAttribute('data-ts-error', value == null ? '' : String(value));
  const apiReady = () => window.turnstile && typeof window.turnstile.render === 'function';
  const host = document.getElementById('turnstileWidget');
  const rendered = host && (
    host.dataset.rendered === '1' ||
    host.querySelector('input[name="cf-turnstile-response"]') !== null ||
    host.querySelector('iframe') !== null
  );
  if (rendered) return {ok: true, reason: 'existing', ready: apiReady()};

  let key = String(window.__TURNSTILE_SITE_KEY__ || '').trim();
  if (!key || key.indexOf('%%') === 0) {
    try {
      const res = await fetch('/api/web/challenge', {cache: 'no-store'});
      const data = await res.json();
      key = (data && data.siteKey) || '';
    } catch (e) { /* fall through to the no-sitekey verdict */ }
  }
  if (!key) return {ok: false, reason: 'no-sitekey'};

  if (!apiReady()) {
    const existing = document.querySelector('script[src*="turnstile/v0/api.js"]');
    if (!existing) {
      const script = document.createElement('script');
      script.src = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';
      script.async = true;
      document.head.appendChild(script);
    }
    return {ok: false, reason: 'api-loading', key: key};
  }

  const container = host || document.body.appendChild(document.createElement('div'));
  if (!container.id) container.id = 'turnstileWidget';
  setError('');
  try {
    window.turnstile.render(container, {
      sitekey: key,
      theme: 'dark',
      callback: (token) => document.documentElement.setAttribute('data-ts-token', token || ''),
      'expired-callback': () => document.documentElement.setAttribute('data-ts-token', ''),
      'error-callback': (code) => setError(code),
    });
  } catch (err) {
    return {ok: false, reason: 'render-failed', detail: String(err && err.message || err)};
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
