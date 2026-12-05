// ==UserScript==
// @name         Vnbypass — Vượt link (captcha thủ công)
// @namespace    https://vnbypass.com/
// @version      1.0.0
// @description  Vượt link rút gọn qua API vnbypass.com. Captcha do bạn tự bấm, script lo phần ký và gọi API, tự chạy tiếp khi kết quả vẫn là link rút gọn.
// @author       Jax
// @match        https://vnbypass.com/*
// @match        https://www.vnbypass.com/*
// @run-at       document-idle
// @grant        none
// @noframes
// ==/UserScript==

(function () {
  'use strict';

  if (window.__VNUS__) return;
  window.__VNUS__ = true;

  const MAX_HOPS = 3;
  const JOB_TIMEOUT_MS = 12 * 60 * 1000;
  const TURNSTILE_WAIT_MS = 5 * 60 * 1000;
  const HISTORY_KEY = 'vnus_history_v1';
  const DOMAINS_KEY = 'vnus_domains_v1';

  // ---------------------------------------------------------------- utilities
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

  function node(tag, props, children) {
    const element = document.createElement(tag);
    if (props) {
      for (const [key, value] of Object.entries(props)) {
        if (key === 'class') element.className = value;
        else if (key === 'text') element.textContent = value;
        else if (key === 'html') element.innerHTML = value;
        else if (key.startsWith('on')) element.addEventListener(key.slice(2), value);
        else if (value !== undefined && value !== null) element.setAttribute(key, value);
      }
    }
    for (const child of children || []) {
      if (child) element.appendChild(typeof child === 'string' ? document.createTextNode(child) : child);
    }
    return element;
  }

  function hostOf(url) {
    try {
      return new URL(url).hostname.replace(/^www\./, '').toLowerCase();
    } catch {
      return '';
    }
  }

  function normalize(raw) {
    const text = String(raw || '').trim();
    if (!text) return '';
    return /^[a-z][a-z0-9+.-]*:\/\//i.test(text) ? text : 'https://' + text.replace(/^\/+/, '');
  }

  function validUrl(url) {
    try {
      const parsed = new URL(url);
      return (parsed.protocol === 'http:' || parsed.protocol === 'https:') && Boolean(parsed.hostname);
    } catch {
      return false;
    }
  }

  // ------------------------------------------------------------ crypto helpers
  function b64url(str) {
    const bytes = new TextEncoder().encode(str);
    let binary = '';
    for (let i = 0; i < bytes.length; i += 1) binary += String.fromCharCode(bytes[i]);
    return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }

  async function hmacHex(keyStr, msg) {
    const encoder = new TextEncoder();
    const key = await crypto.subtle.importKey(
      'raw', encoder.encode(keyStr), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']
    );
    const signature = await crypto.subtle.sign('HMAC', key, encoder.encode(msg));
    return Array.from(new Uint8Array(signature))
      .map((byte) => byte.toString(16).padStart(2, '0'))
      .join('');
  }
  // -------------------------------------------------------- end crypto helpers

  // ------------------------------------------------------------ domain lookup
  let domainsPromise = null;

  function supportedDomains() {
    if (domainsPromise) return domainsPromise;
    domainsPromise = (async () => {
      try {
        const cached = sessionStorage.getItem(DOMAINS_KEY);
        if (cached) return new Set(JSON.parse(cached));
      } catch {
        /* private mode: fall through to the network */
      }
      try {
        const response = await fetch('/supported', { cache: 'no-store' });
        const html = await response.text();
        const found = new Set();
        for (const match of html.matchAll(/data-search="([^"]*)"/g)) {
          for (const token of match[1].split(/\s+/)) {
            const candidate = token.trim().toLowerCase().replace(/\/.*$/, '');
            if (/^[a-z0-9-]+(\.[a-z0-9-]+)*\.[a-z]{2,}$/.test(candidate)) found.add(candidate);
          }
        }
        try {
          sessionStorage.setItem(DOMAINS_KEY, JSON.stringify([...found]));
        } catch {
          /* quota or private mode: the cache is optional */
        }
        return found;
      } catch {
        return new Set();
      }
    })();
    return domainsPromise;
  }

  async function isSupported(url) {
    const host = hostOf(url);
    if (!host) return false;
    const domains = await supportedDomains();
    if (domains.has(host)) return true;
    const parts = host.split('.');
    for (let i = 1; i < parts.length - 1; i += 1) {
      if (domains.has(parts.slice(i).join('.'))) return true;
    }
    return false;
  }

  // --------------------------------------------------------------- turnstile
  function readTurnstile() {
    const input = document.querySelector('input[name="cf-turnstile-response"]');
    const fromInput = input && input.value ? String(input.value).trim() : '';
    const fromGlobal = String(window.__turnstileToken || '').trim();
    return fromInput || fromGlobal;
  }

  function refreshWidget() {
    // The page owns the widget and its widget id; its retry button resets the
    // widget or reloads api.js, which is exactly what a consumed token needs.
    const retry = document.getElementById('captchaRetryBtn');
    if (retry) {
      retry.click();
      return true;
    }
    return false;
  }

  async function takeTurnstile(previous, onTick) {
    if (previous) refreshWidget();
    const started = Date.now();
    while (Date.now() - started < TURNSTILE_WAIT_MS) {
      const token = readTurnstile();
      if (token && token !== previous) return token;
      if (onTick) onTick(Math.round((Date.now() - started) / 1000));
      await sleep(700);
    }
    return '';
  }

  async function v3Token() {
    let key = String(window.__RECAPTCHA_V3_SITE_KEY__ || '').trim();
    if (!key) {
      const tag = document.querySelector('script[src*="recaptcha/api.js"][src*="render="]');
      const match = tag ? /[?&]render=([^&"']+)/.exec(tag.getAttribute('src') || '') : null;
      key = match ? decodeURIComponent(match[1]) : '';
    }
    if (!key.startsWith('6L') || !window.grecaptcha || typeof window.grecaptcha.execute !== 'function') return '';
    try {
      await new Promise((resolve) => {
        const timer = setTimeout(resolve, 4000);
        window.grecaptcha.ready(() => {
          clearTimeout(timer);
          resolve();
        });
      });
      const token = await Promise.race([
        window.grecaptcha.execute(key, { action: 'bypass' }),
        sleep(6000).then(() => ''),
      ]);
      return typeof token === 'string' && token.length > 30 ? token : '';
    } catch {
      return '';
    }
  }

  // --------------------------------------------------------------------- api
  async function getChallenge() {
    const response = await fetch('/api/web/challenge', { cache: 'no-store' });
    const data = await response.json().catch(() => null);
    if (!response.ok || !data || !data.token || !data.nonce || !data.ts) {
      throw new Error((data && data.message) || 'Không mở được phiên xác thực.');
    }
    return data;
  }

  async function postBypass(url, turnstileToken, captchaV3Token) {
    const challenge = await getChallenge();
    const envelope = b64url(JSON.stringify({ url, turnstileToken, captchaV3Token }));
    const signature = await hmacHex(challenge.token, envelope);
    const response = await fetch('/api/web/bypass', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'X-Web-Nonce': challenge.nonce,
        'X-Web-Ts': String(challenge.ts),
        'X-Web-Token': challenge.token,
        'X-Web-Sig': signature,
      },
      body: JSON.stringify({ e: envelope }),
    });
    const data = await response.json().catch(() => null);
    return { http: response.status, data: data || {} };
  }

  async function pollJob(jobId, token) {
    const response = await fetch(
      `/api/web/bypass/job/${encodeURIComponent(jobId)}?token=${encodeURIComponent(token)}`,
      { cache: 'no-store' }
    );
    return response.json().catch(() => null);
  }

  async function answerJob(jobId, token, body) {
    await fetch(
      `/api/web/bypass/job/${encodeURIComponent(jobId)}/answer?token=${encodeURIComponent(token)}`,
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body || {}),
      }
    );
  }

  // ------------------------------------------------------------ captcha panel
  const GRID_TYPES = new Set(['grid3x3', 'relational', 'oddoneout', 'iconrush', 'spatial']);
  const CLICK_TYPES = new Set(['countshapes', 'pointclick']);

  function maxSelection(captcha) {
    if (captcha.type === 'oddoneout' || captcha.type === 'spatial') return 1;
    if (captcha.type === 'iconrush') return 2;
    if (CLICK_TYPES.has(captcha.type)) return (captcha.spec && captcha.spec.pick) || 1;
    return 99;
  }

  function buildCaptcha(captcha, mount, t) {
    return new Promise((resolve) => {
      const selection = [];
      const picked = [];

      const panel = node('div', { class: 'cap' });
      const submit = node('button', { type: 'button', class: 'btn primary', text: t('cap.confirm') });
      const skip = node('button', { type: 'button', class: 'btn', text: t('cap.skip') });

      const close = (body) => {
        panel.remove();
        resolve(body || null);
      };

      const settle = () => {
        let valid = false;
        if (GRID_TYPES.has(captcha.type)) valid = selection.length >= 1;
        else if (CLICK_TYPES.has(captcha.type)) valid = selection.length === maxSelection(captcha);
        else if (captcha.type === 'order') valid = selection.length === (captcha.tiles || []).length;
        else if (captcha.type === 'audio') valid = String(panel.querySelector('.cap-audio')?.value || '').length > 0;
        else if (captcha.type === 'text_image') valid = String(panel.querySelector('.cap-text')?.value || '').trim().length > 0;
        submit.disabled = !valid;
      };

      submit.addEventListener('click', () => {
        if (captcha.type === 'spatial') close({ answer: [selection[0] - 1] });
        else if (GRID_TYPES.has(captcha.type)) close({ answer: [...selection].sort((a, b) => a - b) });
        else if (CLICK_TYPES.has(captcha.type)) close({ answer: selection.map((p) => ({ x: p.x, y: p.y })) });
        else if (captcha.type === 'order') close({ answer: [...selection] });
        else if (captcha.type === 'audio') close({ answer: [Number(panel.querySelector('.cap-audio').value)] });
        else if (captcha.type === 'text_image') close({ answer: { text: panel.querySelector('.cap-text').value.trim() } });
        else close({ skip: true });
      });
      skip.addEventListener('click', () => close({ skip: true }));

      panel.appendChild(node('div', { class: 'cap-q', text: captcha.question || t('cap.title') }));
      const ttl = Number(captcha.ttl || 45);
      const ttlNode = node('div', { class: 'cap-ttl', text: `${ttl}s` });
      panel.appendChild(ttlNode);
      const deadline = Date.now() + ttl * 1000;
      const ticker = setInterval(() => {
        const left = Math.max(0, Math.round((deadline - Date.now()) / 1000));
        ttlNode.textContent = `${left}s`;
        if (left <= 0) {
          clearInterval(ticker);
          close({ skip: true });
        }
      }, 500);
      const stop = () => clearInterval(ticker);
      submit.addEventListener('click', stop);
      skip.addEventListener('click', stop);

      const tiles = Array.isArray(captcha.tiles) ? captcha.tiles : [];

      if (captcha.type === 'recaptcha_iframe' || captcha.frameUrl) {
        panel.appendChild(
          node('iframe', { src: captcha.frameUrl || '', class: 'frame', referrerpolicy: 'no-referrer' })
        );
        const onMessage = (event) => {
          const payload = event.data;
          if (payload && (payload.type === 'LINK4M_RECAPTCHA_TOKEN' || payload.token) && (payload.token || payload.answer)) {
            window.removeEventListener('message', onMessage);
            close({ answer: payload.token || payload.answer });
          }
        };
        window.addEventListener('message', onMessage);
        skip.addEventListener('click', () => window.removeEventListener('message', onMessage));
      } else if (captcha.type === 'recaptcha') {
        const box = node('div', { class: 'recaptcha' });
        panel.appendChild(box);
        const render = (sitekey) => {
          const api = (window.grecaptcha && window.grecaptcha.enterprise) || window.grecaptcha;
          if (!api || typeof api.render !== 'function') return false;
          box.innerHTML = '';
          api.render(box, {
            sitekey,
            theme: 'dark',
            callback: (token) => close({ answer: token }),
          });
          return true;
        };
        const sitekey = captcha.sitekey || '6LcQsTQgAAAAADNQ_pCfukfvS0i9lk4oJTVSs5bZ';
        if (!render(sitekey) && captcha.alternateSitekey) render(captcha.alternateSitekey);
      } else if (GRID_TYPES.has(captcha.type)) {
        const cols = (captcha.spec && captcha.spec.cols) || 3;
        const grid = node('div', { class: 'grid', style: `grid-template-columns:repeat(${cols},1fr)` });
        const limit = maxSelection(captcha);
        tiles.forEach((src, index) => {
          const isReference = captcha.type === 'spatial' && index === 0;
          const tile = node('button', { type: 'button', class: 'tile' }, [
            node('img', { src, alt: isReference ? 'Reference' : `Ô ${index + 1}`, loading: 'lazy' }),
          ]);
          if (isReference) {
            tile.disabled = true;
            tile.classList.add('reference');
          } else {
            tile.addEventListener('click', () => {
              const at = selection.indexOf(index);
              if (at >= 0) {
                selection.splice(at, 1);
                tile.classList.remove('selected');
              } else {
                if (selection.length >= limit) {
                  if (limit === 1) {
                    const previous = selection.shift();
                    const previousTile = grid.children[previous];
                    if (previousTile) previousTile.classList.remove('selected');
                  } else {
                    return;
                  }
                }
                selection.push(index);
                tile.classList.add('selected');
              }
              settle();
            });
          }
          grid.appendChild(tile);
        });
        panel.appendChild(grid);
      } else if (CLICK_TYPES.has(captcha.type)) {
        const wrap = node('div', { class: 'click' });
        const image = node('img', { src: tiles[0] || '', alt: 'Challenge' });
        wrap.appendChild(image);
        const limit = maxSelection(captcha);
        wrap.addEventListener('click', (event) => {
          const rect = wrap.getBoundingClientRect();
          const x = Math.round(((event.clientX - rect.left) / rect.width) * 1000) / 1000;
          const y = Math.round(((event.clientY - rect.top) / rect.height) * 1000) / 1000;
          if (selection.length >= limit) {
            if (limit === 1) {
              selection.length = 0;
              wrap.querySelectorAll('.marker').forEach((marker) => marker.remove());
            } else {
              return;
            }
          }
          selection.push({ x, y });
          const marker = node('span', { class: 'marker', style: `left:${x * 100}%;top:${y * 100}%`, text: String(selection.length) });
          wrap.appendChild(marker);
          settle();
        });
        panel.appendChild(wrap);
      } else if (captcha.type === 'order') {
        const row = node('div', { class: 'grid order' });
        tiles.forEach((src, index) => {
          const badge = node('span', { class: 'num' });
          const tile = node('button', { type: 'button', class: 'tile' }, [
            node('img', { src, alt: `Mục ${index + 1}`, loading: 'lazy' }),
            badge,
          ]);
          tile.addEventListener('click', () => {
            const at = selection.indexOf(index);
            if (at >= 0) {
              selection.splice(at, 1);
              tile.classList.remove('selected');
            } else {
              selection.push(index);
              tile.classList.add('selected');
            }
            row.querySelectorAll('.tile').forEach((each, tileIndex) => {
              const position = selection.indexOf(tileIndex);
              const own = each.querySelector('.num');
              if (own) own.textContent = position >= 0 ? String(position + 1) : '';
              each.classList.toggle('selected', position >= 0);
            });
            settle();
          });
          row.appendChild(tile);
        });
        panel.appendChild(node('p', { class: 'hint', text: t('cap.order') }));
        panel.appendChild(row);
      } else if (captcha.type === 'audio') {
        const audio = node('audio', { controls: 'controls', src: captcha.audio || tiles[0] || '' });
        panel.appendChild(audio);
        const input = node('input', { type: 'number', class: 'cap-audio', placeholder: t('cap.audio') });
        input.addEventListener('input', settle);
        panel.appendChild(input);
      } else if (captcha.type === 'text_image') {
        panel.appendChild(
          node('img', { class: 'textimg', src: captcha.image || '', alt: 'Captcha' })
        );
        const input = node('input', {
          type: 'text',
          class: 'cap-text',
          placeholder: t('cap.text'),
          maxlength: String(captcha.maxLength || 30),
          autocomplete: 'off',
          spellcheck: 'false',
        });
        input.addEventListener('input', settle);
        input.addEventListener('keydown', (event) => {
          if (event.key === 'Enter' && !submit.disabled) {
            event.preventDefault();
            submit.click();
          }
        });
        panel.appendChild(input);
        setTimeout(() => input.focus(), 60);
      } else {
        panel.appendChild(node('p', { class: 'hint', text: t('cap.unknown') }));
      }

      panel.appendChild(node('div', { class: 'row' }, [submit, skip]));
      mount.appendChild(panel);
      settle();
    });
  }

  // ------------------------------------------------------------------ strings
  const VI = {
    'menu': 'Vượt',
    'panel.title': 'Vượt link',
    'panel.placeholder': 'Dán link bị khoá (link4m, linkvertise, lootlabs…)',
    'panel.run': 'Vượt',
    'panel.retry': 'Vượt lại',
    'panel.clear': 'Xoá lịch sử',
    'panel.hint': 'Bạn tự bấm ô Cloudflare. Script ký và gọi API, tự chạy tiếp nếu kết quả vẫn là link rút gọn.',
    'panel.copy': 'Copy',
    'panel.copied': 'Đã copy',
    'panel.chain': 'Chạy tiếp bước {n}?',
    'stage.turnstile': 'Chờ bạn bấm ô Cloudflare… {s}s',
    'stage.turnstile.again': 'Bấm lại ô Cloudflare để lấy token mới… {s}s',
    'stage.sign': 'Đang ký yêu cầu',
    'stage.submit': 'Đang gửi',
    'stage.job': 'Server đang xử lý… {s}s',
    'stage.hop': 'Bước {n}/{max}',
    'cap.title': 'Xác minh',
    'cap.confirm': 'Xác nhận',
    'cap.skip': 'Bỏ qua',
    'cap.order': 'Bấm các ảnh theo đúng thứ tự.',
    'cap.audio': 'Nhập số bạn nghe được',
    'cap.text': 'Nhập nội dung trong ảnh',
    'cap.unknown': 'Loại captcha này không hiển thị được ở đây — bấm Bỏ qua để lấy cái khác.',
    'err.noTurnstile': 'Chưa có token Cloudflare. Bấm vào ô xác minh trên trang rồi thử lại.',
    'err.invalidUrl': 'Link không hợp lệ. Cần dạng https://…',
    'err.rateLimit': 'Server giới hạn tần suất. Nghỉ {s}s rồi chạy lại.',
    'err.timeout': 'Quá thời gian chờ server.',
    'result.done': 'Xong · {s}s',
    'result.fail': 'Không vượt được',
    'result.chain': 'đường đi',
  };

  function t(key, vars) {
    let text = VI[key] || key;
    for (const [name, value] of Object.entries(vars || {})) {
      text = text.replace(new RegExp(`\\{${name}\\}`, 'g'), String(value));
    }
    return text;
  }

  // ----------------------------------------------------------------------- ui
  const STYLE = `
    :host { all: initial; }
    * { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Arial, sans-serif; }
    .fab {
      position: fixed; right: 18px; bottom: 18px; z-index: 2147483000;
      display: flex; align-items: center; gap: 8px;
      padding: 11px 16px; border-radius: 999px; border: 1px solid rgba(238,240,243,0.16);
      background: #e8463b; color: #fff; font-size: 14px; font-weight: 700; cursor: pointer;
      box-shadow: 0 10px 30px rgba(0,0,0,0.45);
    }
    .fab:hover { filter: brightness(1.08); }
    .panel {
      position: fixed; right: 18px; bottom: 70px; z-index: 2147483001;
      width: min(400px, calc(100vw - 24px)); max-height: min(78vh, 720px);
      display: none; flex-direction: column;
      background: #131417; color: #eef0f3; border: 1px solid rgba(238,240,243,0.14);
      border-radius: 14px; box-shadow: 0 24px 64px rgba(0,0,0,0.6); overflow: hidden;
    }
    .panel.open { display: flex; }
    .head { display: flex; align-items: center; gap: 8px; padding: 12px 14px; border-bottom: 1px solid rgba(238,240,243,0.1); }
    .head h3 { margin: 0; font-size: 14px; font-weight: 700; flex: 1; }
    .close { background: none; border: 0; color: #a4a9b0; font-size: 18px; cursor: pointer; line-height: 1; }
    .body { padding: 12px 14px; overflow-y: auto; display: flex; flex-direction: column; gap: 10px; }
    textarea, input[type=text], input[type=number] {
      width: 100%; background: #0b0c0e; color: #eef0f3; border: 1px solid rgba(238,240,243,0.18);
      border-radius: 10px; padding: 10px 12px; font-size: 14px; resize: vertical; outline: none;
    }
    textarea:focus, input:focus { border-color: #e8463b; }
    .row { display: flex; gap: 8px; flex-wrap: wrap; }
    .btn {
      flex: 1; min-width: 92px; padding: 10px 14px; border-radius: 10px; cursor: pointer;
      background: #1f2126; color: #eef0f3; border: 1px solid rgba(238,240,243,0.16);
      font-size: 14px; font-weight: 600;
    }
    .btn.primary { background: #e8463b; border-color: #e8463b; color: #fff; }
    .btn:disabled { opacity: 0.45; cursor: not-allowed; }
    .btn:hover:not(:disabled) { filter: brightness(1.1); }
    .stage { font-size: 13px; color: #a4a9b0; min-height: 18px; }
    .stage b { color: #eef0f3; }
    .result {
      display: none; flex-direction: column; gap: 8px; padding: 10px;
      border: 1px solid rgba(238,240,243,0.14); border-radius: 10px; background: #0b0c0e;
    }
    .result.show { display: flex; }
    .result.ok { border-color: rgba(60,190,120,0.5); }
    .result.bad { border-color: rgba(232,70,59,0.5); }
    .result .route { font-size: 12px; color: #858b93; word-break: break-all; }
    .result .value { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 12.5px; word-break: break-all; color: #eef0f3; }
    .hint { font-size: 12px; color: #858b93; margin: 0; }
    .cap { border: 1px solid rgba(238,240,243,0.16); border-radius: 10px; padding: 10px; display: flex; flex-direction: column; gap: 8px; background: #0b0c0e; }
    .cap-q { font-size: 13px; font-weight: 600; }
    .cap-ttl { font-size: 12px; color: #e8463b; }
    .grid { display: grid; gap: 6px; }
    .grid.order { grid-template-columns: repeat(auto-fit, minmax(64px, 1fr)); }
    .tile { position: relative; padding: 0; border: 2px solid rgba(238,240,243,0.18); border-radius: 8px; overflow: hidden; background: #000; cursor: pointer; }
    .tile img { display: block; width: 100%; height: auto; }
    .tile.selected { border-color: #e8463b; }
    .tile.reference { cursor: default; border-color: rgba(238,240,243,0.32); }
    .num { position: absolute; top: 2px; left: 2px; min-width: 18px; height: 18px; border-radius: 9px; background: #e8463b; color: #fff; font-size: 11px; font-weight: 700; display: flex; align-items: center; justify-content: center; }
    .click { position: relative; cursor: crosshair; line-height: 0; }
    .click img { width: 100%; height: auto; border-radius: 8px; }
    .marker { position: absolute; transform: translate(-50%,-50%); width: 20px; height: 20px; border-radius: 50%; background: rgba(232,70,59,0.85); color: #fff; font-size: 11px; font-weight: 700; display: flex; align-items: center; justify-content: center; pointer-events: none; }
    .textimg { width: 100%; max-height: 140px; object-fit: contain; background: #fff; border-radius: 8px; padding: 6px; }
    .frame { width: 100%; height: 420px; border: 0; border-radius: 8px; background: #fff; }
    .cap-audio, .cap-text { width: 100%; background: #0b0c0e; color: #eef0f3; border: 1px solid rgba(238,240,243,0.18); border-radius: 10px; padding: 10px 12px; font-size: 15px; outline: none; }
    .cap-audio:focus, .cap-text:focus { border-color: #e8463b; }
    .recaptcha { display: flex; justify-content: center; padding: 8px 0; min-height: 80px; }
    .history { display: flex; flex-direction: column; gap: 4px; }
    .history button { text-align: left; background: none; border: 0; color: #a4a9b0; font-size: 12px; cursor: pointer; padding: 4px 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .history button:hover { color: #eef0f3; }
  `;

  const host = document.createElement('div');
  host.id = 'vnus-root';
  host.style.cssText = 'position:fixed;inset:0;width:0;height:0;z-index:2147483000;';
  document.documentElement.appendChild(host);
  const shadow = host.attachShadow({ mode: 'open' });
  shadow.appendChild(node('style', { text: STYLE }));

  const fab = node('button', { class: 'fab', type: 'button', title: t('panel.title') }, [t('menu')]);
  const panel = node('div', { class: 'panel' });
  shadow.appendChild(fab);
  shadow.appendChild(panel);

  const head = node('div', { class: 'head' }, [
    node('h3', { text: t('panel.title') }),
    node('button', { class: 'close', type: 'button', text: '✕', onclick: () => toggle(false) }),
  ]);
  const body = node('div', { class: 'body' });
  panel.appendChild(head);
  panel.appendChild(body);

  const input = node('textarea', { rows: '2', placeholder: t('panel.placeholder'), spellcheck: 'false' });
  const runBtn = node('button', { class: 'btn primary', type: 'button', text: t('panel.run') });
  const clearBtn = node('button', { class: 'btn', type: 'button', text: t('panel.clear') });
  const stage = node('div', { class: 'stage' });
  const result = node('div', { class: 'result' });
  const route = node('div', { class: 'route' });
  const value = node('div', { class: 'value' });
  const actions = node('div', { class: 'row' });
  const history = node('div', { class: 'history' });
  const captchaMount = node('div', {});

  result.appendChild(route);
  result.appendChild(value);
  result.appendChild(actions);
  body.appendChild(input);
  body.appendChild(node('div', { class: 'row' }, [runBtn, clearBtn]));
  body.appendChild(node('p', { class: 'hint', text: t('panel.hint') }));
  body.appendChild(stage);
  body.appendChild(captchaMount);
  body.appendChild(result);
  body.appendChild(history);

  function toggle(open) {
    const next = open === undefined ? !panel.classList.contains('open') : open;
    panel.classList.toggle('open', next);
    if (next) setTimeout(() => input.focus(), 40);
  }

  fab.addEventListener('click', () => toggle());
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && panel.classList.contains('open')) toggle(false);
  });

  // A nav entry so the tool is discoverable from the site's own menu.
  function mountNav() {
    const nav = document.querySelector('.nav');
    if (nav && !nav.querySelector('#vnus-nav')) {
      const link = node('a', { href: '#', id: 'vnus-nav' }, [node('span', { text: t('menu') })]);
      link.addEventListener('click', (event) => {
        event.preventDefault();
        toggle(true);
      });
      nav.appendChild(link);
    }
    const menu = document.getElementById('menuPanel');
    if (menu && !menu.querySelector('#vnus-nav-mobile')) {
      const item = node('a', { href: '#', id: 'vnus-nav-mobile' }, [node('span', { text: t('menu') })]);
      item.addEventListener('click', (event) => {
        event.preventDefault();
        menu.hidden = true;
        toggle(true);
      });
      menu.appendChild(item);
    }
  }

  // --------------------------------------------------------------- history
  function loadHistory() {
    try {
      return JSON.parse(localStorage.getItem(HISTORY_KEY) || '[]');
    } catch {
      return [];
    }
  }

  function saveHistory(items) {
    try {
      localStorage.setItem(HISTORY_KEY, JSON.stringify(items.slice(0, 12)));
    } catch {
      /* storage is optional */
    }
  }

  function renderHistory() {
    history.innerHTML = '';
    for (const item of loadHistory()) {
      const button = node('button', { type: 'button', title: item.result || item.url, text: item.url });
      button.addEventListener('click', () => {
        input.value = item.url;
        toggle(true);
      });
      history.appendChild(button);
    }
  }

  function remember(url, output) {
    const items = loadHistory().filter((item) => item.url !== url);
    items.unshift({ url, result: output || '', at: Date.now() });
    saveHistory(items);
    renderHistory();
  }

  // ------------------------------------------------------------------ runner
  let busy = false;

  function setStage(text) {
    stage.textContent = text;
  }

  function showResult(ok, routeText, valueText) {
    result.className = `result show ${ok ? 'ok' : 'bad'}`;
    route.textContent = routeText || '';
    value.textContent = valueText || '';
    actions.innerHTML = '';
    if (valueText) {
      const copy = node('button', { class: 'btn', type: 'button', text: t('panel.copy') });
      copy.addEventListener('click', async () => {
        try {
          await navigator.clipboard.writeText(valueText);
          copy.textContent = t('panel.copied');
          setTimeout(() => {
            copy.textContent = t('panel.copy');
          }, 1200);
        } catch {
          /* clipboard can be denied; the text is selectable anyway */
        }
      });
      actions.appendChild(copy);
    }
  }

  async function runHop(url, previousToken, hop, maxHops) {
    setStage(t('stage.hop', { n: hop, max: maxHops }) + ' · ' + t('stage.turnstile', { s: 0 }));
    const token = await takeTurnstile(previousToken, (seconds) => {
      setStage(
        t('stage.hop', { n: hop, max: maxHops }) + ' · ' +
        t(previousToken ? 'stage.turnstile.again' : 'stage.turnstile', { s: seconds })
      );
    });
    if (!token) throw new Error(t('err.noTurnstile'));

    setStage(t('stage.sign'));
    const v3 = await v3Token();

    setStage(t('stage.submit'));
    let response = await postBypass(url, token, v3);
    if (response.http === 403 && /Invalid or expired request session/i.test(response.data.message || '')) {
      response = await postBypass(url, token, v3);
    }

    if (response.http === 429) {
      const wait = Math.max(30, Math.min(600, (parseInt(String(response.data.message || '').match(/(\d+)\s*minute/)?.[1] || '1', 10)) * 60));
      setStage(t('err.rateLimit', { s: wait }));
      await sleep(wait * 1000);
      response = await postBypass(url, token, v3);
    }

    if (response.data.status === 'success' && response.data.result) return { result: response.data, token };
    if (response.http !== 202 || !response.data.jobId || !response.data.token) {
      throw new Error(response.data.message || `Server từ chối (HTTP ${response.http})`);
    }
    return { result: await waitJob(response.data.jobId, response.data.token, response.data.poll || 4000), token };
  }

  async function waitJob(jobId, token, pollMs) {
    const started = Date.now();
    while (Date.now() - started < JOB_TIMEOUT_MS) {
      await sleep(Math.max(2000, Number(pollMs) || 4000));
      const payload = await pollJob(jobId, token);
      if (!payload) continue;
      if (payload.status === 'success' || payload.status === 'error') return payload;
      setStage(t('stage.job', { s: Math.round((Date.now() - started) / 1000) }));
      if (payload.status === 'captcha' && payload.captcha) {
        const answer = await buildCaptcha(payload.captcha, captchaMount, t);
        await answerJob(jobId, token, answer || { skip: true });
      }
    }
    throw new Error(t('err.timeout'));
  }

  async function run() {
    if (busy) return;
    const url = normalize(input.value);
    if (!validUrl(url)) {
      showResult(false, '', t('err.invalidUrl'));
      return;
    }

    busy = true;
    runBtn.disabled = true;
    captchaMount.innerHTML = '';
    result.className = 'result';
    const routeHosts = [hostOf(url)];
    const chain = [];
    let token = '';
    let lastUrl = url;

    try {
      for (let hop = 1; hop <= MAX_HOPS; hop += 1) {
        lastUrl = hop === 1 ? url : chain[chain.length - 1].next;
        const { result: payload, token: used } = await runHop(lastUrl, token, hop, MAX_HOPS);
        token = used;
        chain.push({ url: lastUrl, payload });

        if (payload.status !== 'success' || !payload.result) break;

        const next = normalize(payload.result);
        const nextHost = hostOf(next);
        if (!payload.isUrl || !validUrl(next) || routeHosts.includes(nextHost)) {
          if (nextHost && !routeHosts.includes(nextHost)) routeHosts.push(nextHost);
          break;
        }
        if (!(await isSupported(next))) {
          routeHosts.push(nextHost);
          break;
        }
        chain[chain.length - 1].next = next;
        routeHosts.push(nextHost);
      }

      const last = chain[chain.length - 1];
      const routeText = routeHosts.join(' → ');
      if (last && last.payload.status === 'success' && last.payload.result) {
        const elapsed = Number(last.payload.elapsed || last.payload.time || 0);
        showResult(
          true,
          `${t('result.done', { s: elapsed.toFixed(2) })} · ${chain.length} bước · ${routeText}`,
          last.payload.result
        );
        remember(url, last.payload.result);
      } else {
        const message = (last && last.payload && last.payload.message) || t('result.fail');
        showResult(false, `${t('result.fail')} · ${routeText}`, message);
      }
      setStage('');
    } catch (error) {
      showResult(false, '', String(error && error.message ? error.message : error));
      setStage('');
    } finally {
      busy = false;
      runBtn.disabled = false;
    }
  }

  runBtn.addEventListener('click', run);
  input.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      run();
    }
  });
  clearBtn.addEventListener('click', () => {
    saveHistory([]);
    renderHistory();
  });

  renderHistory();
  mountNav();
  // The nav can be re-rendered by the page; retry briefly instead of observing forever.
  let navTries = 0;
  const navTimer = setInterval(() => {
    mountNav();
    navTries += 1;
    if (navTries > 20) clearInterval(navTimer);
  }, 500);
})();
