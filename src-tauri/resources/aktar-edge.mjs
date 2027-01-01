// Aktar Edge 1.1.0 (schema 1). MIT License. Source: https://github.com/getaktar/edge

// src/env.ts
var VERSION = "1.1.0";
var APP = "aktar-edge";
var FEATURES = ["stats", "events", "notify", "limits", "links", "feedback", "origins", "redirects"];
var RESERVED = "_aktar/";
var LIMITED_PREFIX = "aktar-limited/";
function json(body, status = 200, headers = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store", ...headers }
  });
}
function error(status, message) {
  return json({ error: message }, status);
}
function notFound() {
  return new Response("Not found", {
    status: 404,
    headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" }
  });
}
function now() {
  return Math.floor(Date.now() / 1e3);
}
var UNFURLER = /bot\b|crawler|spider|slurp|facebookexternalhit|facebookcatalog|embedly|quora link preview|outbrain|pinterest|vkshare|w3c_validator|whatsapp|telegrambot|discordbot|slackbot|slack-imgproxy|twitterbot|linkedinbot|skypeuripreview|redditbot|applebot|bingpreview|google-pagerenderer|googleother|mastodon|iframely|headlesschrome/i;
function isUnfurler(request) {
  return UNFURLER.test(request.headers.get("user-agent") ?? "");
}
function isBot(request) {
  const agent = request.headers.get("user-agent") ?? "";
  return agent === "" || /^(curl|wget)\//i.test(agent) || UNFURLER.test(agent);
}
function keyFromPath(pathname) {
  try {
    const key = decodeURIComponent(pathname.replace(/^\/+/, ""));
    if (key === "" || key.includes("\0")) return null;
    return key;
  } catch {
    return null;
  }
}
async function readJSON(request, maxBytes = 1e6) {
  const length = Number(request.headers.get("content-length") ?? "0");
  if (length > maxBytes) return null;
  try {
    const text = await request.text();
    if (text.length > maxBytes) return null;
    return JSON.parse(text);
  } catch {
    return null;
  }
}

// src/cache.ts
var MAX_SECONDS = 60;
var MAX_BYTES = 8 * 1024 * 1024;
var UNTIL = "x-aktar-until";
var OWN = "x-aktar-cache-control";
var ENCRYPTED = /(^|\/)e\/[0-9A-Za-z]{22}$/;
var MARKUP = /^(text\/html|application\/xhtml\+xml|application\/json|[^;]*\+json)\s*(;|$)/i;
function cacheURL(url, key) {
  if (url.protocol !== "https:" || /(^|\.)workers\.dev$|^localhost$|^[\d.]+$|^\[/.test(url.hostname)) return null;
  if (key.startsWith("tmp/") || key.startsWith(LIMITED_PREFIX) || key.includes(`/${LIMITED_PREFIX}`)) return null;
  if (key.split("/").some((part) => part.startsWith(".")) || ENCRYPTED.test(key)) return null;
  if (/\.(x?html?|json)$/i.test(key)) return null;
  return `https://${url.host}/${RESERVED}cache/${key.split("/").map(encodeURIComponent).join("/")}`;
}
async function fromCache(address, request) {
  const headers = new Headers();
  for (const name of ["range", "if-none-match", "if-modified-since"]) {
    const value = request.headers.get(name);
    if (value) headers.set(name, value);
  }
  if (headers.get("range")?.includes(",")) return null;
  for (const name of ["if-range", "if-match", "if-unmodified-since"]) if (request.headers.has(name)) return null;
  let hit;
  try {
    hit = await caches.default.match(new Request(address, { headers }));
  } catch {
    return null;
  }
  if (!hit) return null;
  if (![200, 206, 304].includes(hit.status) || !(Number(hit.headers.get(UNTIL)) > Date.now())) {
    await hit.body?.cancel();
    return null;
  }
  const response = new Response(hit.body, hit);
  const own = response.headers.get(OWN);
  if (own) response.headers.set("cache-control", own);
  else response.headers.delete("cache-control");
  for (const name of [UNTIL, OWN, "cf-cache-status"]) response.headers.delete(name);
  return response;
}
function cacheSeconds(status, headers) {
  if (status !== 200) return 0;
  const type = headers.get("content-type") ?? "";
  if (MARKUP.test(type) || headers.has("set-cookie") || headers.has("vary") || headers.has("content-encoding")) return 0;
  const length = headers.get("content-length");
  if (length === null || !/^\d+$/.test(length) || Number(length) > MAX_BYTES) return 0;
  const rules = new Map(
    (headers.get("cache-control") ?? "").toLowerCase().split(",").map((part) => part.trim().split("=")).map(([name, value]) => [name.trim(), (value ?? "").trim().replace(/^"|"$/g, "")])
  );
  if (["no-store", "no-cache", "private"].some((name) => rules.has(name))) return 0;
  const age = rules.get("s-maxage") ?? rules.get("max-age");
  if (age !== void 0) return /^\d+$/.test(age) ? Math.min(MAX_SECONDS, Number(age)) : 0;
  const expires = headers.get("expires");
  if (expires !== null) {
    const left = Math.floor((Date.parse(expires) - Date.now()) / 1e3);
    return left > 0 ? Math.min(MAX_SECONDS, left) : 0;
  }
  return MAX_SECONDS;
}
async function intoCache(address, copy, seconds, readAt) {
  copy.headers.set(OWN, copy.headers.get("cache-control") ?? "");
  copy.headers.set(UNTIL, String(readAt + seconds * 1e3));
  copy.headers.set("cache-control", `public, max-age=${seconds}`);
  try {
    await caches.default.put(address, copy);
  } catch {
    await copy.body?.cancel().catch(() => {
    });
  }
}
async function dropFromCache(url, keys) {
  const addresses = keys.map((key) => cacheURL(url, key)).filter((address) => address !== null);
  await Promise.all(addresses.map((address) => caches.default.delete(address).catch(() => false)));
}

// src/crypto.ts
var encoder = new TextEncoder();
function base64url(bytes) {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let binary = "";
  for (const b of view) binary += String.fromCharCode(b);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
function fromBase64url(text) {
  if (!/^[A-Za-z0-9_-]*$/.test(text)) return null;
  const padded = text.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((text.length + 3) % 4);
  try {
    const binary = atob(padded);
    const out = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}
function hex(bytes) {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  return Array.from(view, (b) => b.toString(16).padStart(2, "0")).join("");
}
async function sha256(data) {
  const bytes = typeof data === "string" ? encoder.encode(data) : data;
  return new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
}
async function hmac(key, message) {
  const raw = typeof key === "string" ? encoder.encode(key) : key;
  const cryptoKey = await crypto.subtle.importKey("raw", raw, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return new Uint8Array(await crypto.subtle.sign("HMAC", cryptoKey, encoder.encode(message)));
}
async function sameSecret(a, b) {
  const [x, y] = await Promise.all([sha256(a), sha256(b)]);
  let diff = 0;
  for (let i = 0; i < x.length; i++) diff |= x[i] ^ y[i];
  return diff === 0 && a.length === b.length;
}
function linkKey(edgeKey) {
  return hmac(edgeKey, "aktar-edge-link-key-v1");
}
async function sealKey(edgeKey) {
  const raw = await hmac(edgeKey, "aktar-edge-seal-key-v1");
  return crypto.subtle.importKey("raw", raw, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
}
async function seal(edgeKey, plaintext) {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const key = await sealKey(edgeKey);
  const sealed = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, encoder.encode(plaintext)));
  const out = new Uint8Array(iv.length + sealed.length);
  out.set(iv);
  out.set(sealed, iv.length);
  return base64url(out);
}
async function unseal(edgeKey, sealed) {
  const bytes = fromBase64url(sealed);
  if (!bytes || bytes.length < 29) return null;
  try {
    const key = await sealKey(edgeKey);
    const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv: bytes.slice(0, 12) }, key, bytes.slice(12));
    return new TextDecoder().decode(plain);
  } catch {
    return null;
  }
}
async function signLink(edgeKey, payload) {
  const json2 = JSON.stringify({ k: payload.k, x: payload.x });
  const p = base64url(encoder.encode(json2));
  const sig = (await hmac(await linkKey(edgeKey), "aktar-edge-link-v1:" + p)).slice(0, 16);
  return `${p}.${base64url(sig)}`;
}
async function verifyLink(edgeKey, token, now2) {
  const dot = token.indexOf(".");
  if (dot <= 0 || dot === token.length - 1 || token.indexOf(".", dot + 1) !== -1) return { ok: false, reason: "malformed" };
  const p = token.slice(0, dot);
  const sig = token.slice(dot + 1);
  const given = fromBase64url(sig);
  const raw = fromBase64url(p);
  if (!given || given.length !== 16 || !raw) return { ok: false, reason: "malformed" };
  const expected = (await hmac(await linkKey(edgeKey), "aktar-edge-link-v1:" + p)).slice(0, 16);
  let diff = 0;
  for (let i = 0; i < 16; i++) diff |= expected[i] ^ given[i];
  if (diff !== 0) return { ok: false, reason: "signature" };
  let payload;
  try {
    payload = JSON.parse(new TextDecoder().decode(raw));
  } catch {
    return { ok: false, reason: "malformed" };
  }
  const { k, x } = payload ?? {};
  if (typeof k !== "string" || k.length === 0 || typeof x !== "number" || !Number.isFinite(x)) return { ok: false, reason: "malformed" };
  if (x <= now2) return { ok: false, reason: "expired" };
  return { ok: true, payload: { k, x }, sig };
}

// src/config.ts
var DEFAULTS = {
  notifyUrl: null,
  notifyFormat: "json",
  notifyKinds: ["first_view", "limit_reached", "comment"],
  turnstileSiteKey: null,
  hasTurnstileSecret: false
};
var EVENT_KINDS = ["first_view", "limit_reached", "comment"];
var cache = null;
function clearConfigCache() {
  cache = null;
}
function primeConfig(rows) {
  const map = new Map(rows.map((row) => [row.k, row.v]));
  cache = { at: Date.now(), values: map };
  return map;
}
async function values(env) {
  if (cache && Date.now() - cache.at < 3e4) return cache.values;
  const { results } = await env.DB.prepare(`SELECT k, v FROM meta`).all();
  return primeConfig(results ?? []);
}
async function readConfig(env) {
  const map = await values(env);
  let kinds = DEFAULTS.notifyKinds;
  try {
    const parsed = JSON.parse(map.get("notify_kinds") ?? "null");
    if (Array.isArray(parsed)) kinds = parsed.filter((k) => EVENT_KINDS.includes(k));
  } catch {
  }
  return {
    notifyUrl: map.get("notify_url") || null,
    notifyFormat: map.get("notify_format") === "ntfy" ? "ntfy" : "json",
    notifyKinds: kinds,
    turnstileSiteKey: map.get("turnstile_site_key") || null,
    hasTurnstileSecret: !!map.get("turnstile_secret")
  };
}
async function turnstileSecret(env) {
  const sealed = (await values(env)).get("turnstile_secret");
  return sealed ? unseal(env.EDGE_KEY, sealed) : null;
}
async function writeConfig(env, input) {
  const statements = [];
  const set = (k, v) => statements.push(
    v === null ? env.DB.prepare(`DELETE FROM meta WHERE k = ?`).bind(k) : env.DB.prepare(`INSERT INTO meta (k, v) VALUES (?, ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v`).bind(k, v)
  );
  if (input.notifyUrl !== void 0) {
    if (input.notifyUrl !== null && !/^https:\/\/\S+$/.test(input.notifyUrl)) return "notifyUrl must be an https URL";
    set("notify_url", input.notifyUrl);
  }
  if (input.notifyFormat !== void 0) {
    if (input.notifyFormat !== "ntfy" && input.notifyFormat !== "json") return "notifyFormat must be ntfy or json";
    set("notify_format", input.notifyFormat);
  }
  if (input.notifyKinds !== void 0) {
    if (!Array.isArray(input.notifyKinds) || input.notifyKinds.some((k) => !EVENT_KINDS.includes(k))) return "unknown event kind";
    set("notify_kinds", JSON.stringify(input.notifyKinds));
  }
  if (input.turnstileSiteKey !== void 0) {
    if (input.turnstileSiteKey !== null && !/^[0-9A-Za-z_-]{8,100}$/.test(input.turnstileSiteKey)) return "turnstileSiteKey looks wrong";
    set("turnstile_site_key", input.turnstileSiteKey);
  }
  if (input.turnstileSecret !== void 0) {
    set("turnstile_secret", input.turnstileSecret === null ? null : await seal(env.EDGE_KEY, input.turnstileSecret));
  }
  if (statements.length > 0) await env.DB.batch(statements);
  clearConfigCache();
  return null;
}

// src/stats.ts
function classify(key, request, bot) {
  if (request.method !== "GET") return null;
  const range = request.headers.get("range");
  if (range && !/^bytes=0-/.test(range.trim())) return null;
  if (bot) return "bot";
  if (key.endsWith(".html") || request.headers.get("sec-fetch-dest") === "document") return "view";
  return "download";
}
async function count(env, key, hit, country2) {
  const at = now();
  const row = await env.DB.prepare(
    `INSERT INTO stats (key, views, downloads, bots, first_at, last_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
     ON CONFLICT (key) DO UPDATE SET
       views = views + excluded.views,
       downloads = downloads + excluded.downloads,
       bots = bots + excluded.bots,
       first_at = COALESCE(stats.first_at, excluded.first_at),
       last_at = COALESCE(excluded.last_at, stats.last_at)
     RETURNING views, downloads, first_at`
  ).bind(key, hit === "view" ? 1 : 0, hit === "download" ? 1 : 0, hit === "bot" ? 1 : 0, hit === "bot" ? null : at, hit === "bot" ? null : at).first();
  if (hit !== "bot" && row && row.views + row.downloads === 1) {
    await addEvent(env, "first_view", key, country2, null);
  }
}
async function addEvent(env, kind, key, country2, detail) {
  const at = now();
  const row = await env.DB.prepare(`INSERT INTO events (kind, key, at, country, detail) VALUES (?, ?, ?, ?, ?) RETURNING id`).bind(kind, key, at, country2, detail).first();
  if (row && row.id % 100 === 0) {
    await env.DB.prepare(`DELETE FROM events WHERE id <= ?`).bind(row.id - 2e3).run();
  }
  await notify(env, { id: row?.id ?? 0, kind, key, at, country: country2, detail });
}
async function notify(env, event) {
  const config = await readConfig(env);
  if (!config.notifyUrl || !config.notifyKinds.includes(event.kind)) return;
  const name = event.key.split("/").pop() || event.key;
  const titles = {
    first_view: "First view",
    limit_reached: "Download limit reached",
    comment: "New comment"
  };
  try {
    if (config.notifyFormat === "ntfy") {
      const body = event.kind === "comment" && event.detail ? `${name}: ${event.detail}` : name;
      await fetch(config.notifyUrl, {
        method: "POST",
        headers: { Title: titles[event.kind] ?? event.kind, Tags: "aktar", "Content-Type": "text/plain; charset=utf-8" },
        body
      });
    } else {
      await fetch(config.notifyUrl, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ app: "aktar-edge", ...event, title: titles[event.kind] ?? event.kind, name })
      });
    }
  } catch {
  }
}
async function statsFor(env, keys) {
  const out = {};
  for (let i = 0; i < keys.length; i += 50) {
    const chunk = keys.slice(i, i + 50);
    const { results } = await env.DB.prepare(`SELECT * FROM stats WHERE key IN (${chunk.map(() => "?").join(",")})`).bind(...chunk).all();
    for (const row of results ?? []) {
      out[row.key] = { views: row.views, downloads: row.downloads, bots: row.bots, firstAt: row.first_at, lastAt: row.last_at };
    }
  }
  return out;
}
async function importStats(env, items) {
  const statements = items.filter((item) => typeof item.key === "string" && item.key.length > 0).map(
    (item) => env.DB.prepare(
      `INSERT INTO stats (key, views, downloads, bots) VALUES (?, ?, ?, 0)
         ON CONFLICT (key) DO UPDATE SET views = views + excluded.views, downloads = downloads + excluded.downloads`
    ).bind(item.key, Math.max(0, Math.floor(item.views ?? 0)), Math.max(0, Math.floor(item.downloads ?? 0)))
  );
  for (let i = 0; i < statements.length; i += 100) await env.DB.batch(statements.slice(i, i + 100));
  return statements.length;
}
async function eventsSince(env, since, limit) {
  const { results } = await env.DB.prepare(`SELECT * FROM events WHERE id > ? ORDER BY id LIMIT ?`).bind(since, limit).all();
  return results ?? [];
}

// src/widget.ts
var STRINGS = {
  // title, name, body, send, empty, failed, anonymous, too many
  en: ["Comments", "Your name (optional)", "Write a comment\u2026", "Send", "No comments yet.", "Couldn\u2019t send the comment. Try again.", "Anonymous", "Too many comments. Try again later."],
  tr: ["Yorumlar", "Ad\u0131n\u0131z (iste\u011Fe ba\u011Fl\u0131)", "Yorum yaz\u0131n\u2026", "G\xF6nder", "Hen\xFCz yorum yok.", "Yorum g\xF6nderilemedi. Yeniden deneyin.", "Anonim", "\xC7ok fazla yorum g\xF6nderildi. Daha sonra yeniden deneyin."],
  de: ["Kommentare", "Dein Name (optional)", "Kommentar schreiben \u2026", "Senden", "Noch keine Kommentare.", "Der Kommentar konnte nicht gesendet werden. Versuche es erneut.", "Anonym", "Zu viele Kommentare. Versuche es sp\xE4ter erneut."],
  fr: ["Commentaires", "Votre nom (facultatif)", "\xC9crire un commentaire\u2026", "Envoyer", "Aucun commentaire pour l\u2019instant.", "Impossible d\u2019envoyer le commentaire. R\xE9essayez.", "Anonyme", "Trop de commentaires. R\xE9essayez plus tard."],
  es: ["Comentarios", "Tu nombre (opcional)", "Escribe un comentario\u2026", "Enviar", "A\xFAn no hay comentarios.", "No se pudo enviar el comentario. Int\xE9ntalo de nuevo.", "An\xF3nimo", "Demasiados comentarios. Int\xE9ntalo m\xE1s tarde."],
  "pt-BR": ["Coment\xE1rios", "Seu nome (opcional)", "Escreva um coment\xE1rio\u2026", "Enviar", "Ainda n\xE3o h\xE1 coment\xE1rios.", "N\xE3o foi poss\xEDvel enviar o coment\xE1rio. Tente novamente.", "An\xF4nimo", "Coment\xE1rios demais. Tente mais tarde."],
  it: ["Commenti", "Il tuo nome (facoltativo)", "Scrivi un commento\u2026", "Invia", "Ancora nessun commento.", "Impossibile inviare il commento. Riprova.", "Anonimo", "Troppi commenti. Riprova pi\xF9 tardi."],
  nl: ["Reacties", "Je naam (optioneel)", "Schrijf een reactie\u2026", "Versturen", "Nog geen reacties.", "Kan de reactie niet versturen. Probeer het opnieuw.", "Anoniem", "Te veel reacties. Probeer het later opnieuw."],
  pl: ["Komentarze", "Twoje imi\u0119 (opcjonalnie)", "Napisz komentarz\u2026", "Wy\u015Blij", "Brak komentarzy.", "Nie uda\u0142o si\u0119 wys\u0142a\u0107 komentarza. Spr\xF3buj ponownie.", "Anonim", "Zbyt wiele komentarzy. Spr\xF3buj p\xF3\u017Aniej."],
  ru: ["\u041A\u043E\u043C\u043C\u0435\u043D\u0442\u0430\u0440\u0438\u0438", "\u0412\u0430\u0448\u0435 \u0438\u043C\u044F (\u043D\u0435\u043E\u0431\u044F\u0437\u0430\u0442\u0435\u043B\u044C\u043D\u043E)", "\u041D\u0430\u043F\u0438\u0448\u0438\u0442\u0435 \u043A\u043E\u043C\u043C\u0435\u043D\u0442\u0430\u0440\u0438\u0439\u2026", "\u041E\u0442\u043F\u0440\u0430\u0432\u0438\u0442\u044C", "\u041A\u043E\u043C\u043C\u0435\u043D\u0442\u0430\u0440\u0438\u0435\u0432 \u043F\u043E\u043A\u0430 \u043D\u0435\u0442.", "\u041D\u0435 \u0443\u0434\u0430\u043B\u043E\u0441\u044C \u043E\u0442\u043F\u0440\u0430\u0432\u0438\u0442\u044C \u043A\u043E\u043C\u043C\u0435\u043D\u0442\u0430\u0440\u0438\u0439. \u041F\u043E\u043F\u0440\u043E\u0431\u0443\u0439\u0442\u0435 \u0435\u0449\u0451 \u0440\u0430\u0437.", "\u0410\u043D\u043E\u043D\u0438\u043C", "\u0421\u043B\u0438\u0448\u043A\u043E\u043C \u043C\u043D\u043E\u0433\u043E \u043A\u043E\u043C\u043C\u0435\u043D\u0442\u0430\u0440\u0438\u0435\u0432. \u041F\u043E\u043F\u0440\u043E\u0431\u0443\u0439\u0442\u0435 \u043F\u043E\u0437\u0436\u0435."],
  uk: ["\u041A\u043E\u043C\u0435\u043D\u0442\u0430\u0440\u0456", "\u0412\u0430\u0448\u0435 \u0456\u043C\u2019\u044F (\u043D\u0435\u043E\u0431\u043E\u0432\u2019\u044F\u0437\u043A\u043E\u0432\u043E)", "\u041D\u0430\u043F\u0438\u0448\u0456\u0442\u044C \u043A\u043E\u043C\u0435\u043D\u0442\u0430\u0440\u2026", "\u041D\u0430\u0434\u0456\u0441\u043B\u0430\u0442\u0438", "\u041A\u043E\u043C\u0435\u043D\u0442\u0430\u0440\u0456\u0432 \u0449\u0435 \u043D\u0435\u043C\u0430\u0454.", "\u041D\u0435 \u0432\u0434\u0430\u043B\u043E\u0441\u044F \u043D\u0430\u0434\u0456\u0441\u043B\u0430\u0442\u0438 \u043A\u043E\u043C\u0435\u043D\u0442\u0430\u0440. \u0421\u043F\u0440\u043E\u0431\u0443\u0439\u0442\u0435 \u0449\u0435 \u0440\u0430\u0437.", "\u0410\u043D\u043E\u043D\u0456\u043C", "\u0417\u0430\u0431\u0430\u0433\u0430\u0442\u043E \u043A\u043E\u043C\u0435\u043D\u0442\u0430\u0440\u0456\u0432. \u0421\u043F\u0440\u043E\u0431\u0443\u0439\u0442\u0435 \u043F\u0456\u0437\u043D\u0456\u0448\u0435."],
  id: ["Komentar", "Nama Anda (opsional)", "Tulis komentar\u2026", "Kirim", "Belum ada komentar.", "Komentar tidak dapat dikirim. Coba lagi.", "Anonim", "Terlalu banyak komentar. Coba lagi nanti."],
  vi: ["B\xECnh lu\u1EADn", "T\xEAn c\u1EE7a b\u1EA1n (kh\xF4ng b\u1EAFt bu\u1ED9c)", "Vi\u1EBFt b\xECnh lu\u1EADn\u2026", "G\u1EEDi", "Ch\u01B0a c\xF3 b\xECnh lu\u1EADn n\xE0o.", "Kh\xF4ng g\u1EEDi \u0111\u01B0\u1EE3c b\xECnh lu\u1EADn. H\xE3y th\u1EED l\u1EA1i.", "\u1EA8n danh", "Qu\xE1 nhi\u1EC1u b\xECnh lu\u1EADn. H\xE3y th\u1EED l\u1EA1i sau."],
  ja: ["\u30B3\u30E1\u30F3\u30C8", "\u304A\u540D\u524D\uFF08\u4EFB\u610F\uFF09", "\u30B3\u30E1\u30F3\u30C8\u3092\u66F8\u304F\u2026", "\u9001\u4FE1", "\u307E\u3060\u30B3\u30E1\u30F3\u30C8\u306F\u3042\u308A\u307E\u305B\u3093\u3002", "\u30B3\u30E1\u30F3\u30C8\u3092\u9001\u4FE1\u3067\u304D\u307E\u305B\u3093\u3067\u3057\u305F\u3002\u3082\u3046\u4E00\u5EA6\u304A\u8A66\u3057\u304F\u3060\u3055\u3044\u3002", "\u533F\u540D", "\u30B3\u30E1\u30F3\u30C8\u304C\u591A\u3059\u304E\u307E\u3059\u3002\u3057\u3070\u3089\u304F\u3057\u3066\u304B\u3089\u304A\u8A66\u3057\u304F\u3060\u3055\u3044\u3002"],
  "zh-Hans": ["\u8BC4\u8BBA", "\u4F60\u7684\u540D\u5B57\uFF08\u53EF\u9009\uFF09", "\u5199\u8BC4\u8BBA\u2026", "\u53D1\u9001", "\u8FD8\u6CA1\u6709\u8BC4\u8BBA\u3002", "\u65E0\u6CD5\u53D1\u9001\u8BC4\u8BBA\u3002\u8BF7\u91CD\u8BD5\u3002", "\u533F\u540D", "\u8BC4\u8BBA\u8FC7\u591A\u3002\u8BF7\u7A0D\u540E\u518D\u8BD5\u3002"],
  "zh-Hant": ["\u7559\u8A00", "\u4F60\u7684\u540D\u5B57\uFF08\u9078\u586B\uFF09", "\u64B0\u5BEB\u7559\u8A00\u2026", "\u50B3\u9001", "\u5C1A\u7121\u7559\u8A00\u3002", "\u7121\u6CD5\u50B3\u9001\u7559\u8A00\u3002\u8ACB\u518D\u8A66\u4E00\u6B21\u3002", "\u533F\u540D", "\u7559\u8A00\u904E\u591A\u3002\u8ACB\u7A0D\u5F8C\u518D\u8A66\u3002"],
  ko: ["\uB313\uAE00", "\uC774\uB984(\uC120\uD0DD \uC0AC\uD56D)", "\uB313\uAE00 \uC4F0\uAE30\u2026", "\uBCF4\uB0B4\uAE30", "\uC544\uC9C1 \uB313\uAE00\uC774 \uC5C6\uC2B5\uB2C8\uB2E4.", "\uB313\uAE00\uC744 \uBCF4\uB0B4\uC9C0 \uBABB\uD588\uC2B5\uB2C8\uB2E4. \uB2E4\uC2DC \uC2DC\uB3C4\uD558\uC138\uC694.", "\uC775\uBA85", "\uB313\uAE00\uC774 \uB108\uBB34 \uB9CE\uC2B5\uB2C8\uB2E4. \uB098\uC911\uC5D0 \uB2E4\uC2DC \uC2DC\uB3C4\uD558\uC138\uC694."]
};
var WIDGET_LANGUAGES = Object.keys(STRINGS);
var WIDGET_JS = `(() => {
  'use strict';
  const root = document.getElementById('aktar-feedback');
  if (!root || root.dataset.ready) return;
  root.dataset.ready = '1';
  const page = root.dataset.page || '';
  const S = ${JSON.stringify(STRINGS)};
  const pick = () => {
    for (const raw of navigator.languages || [navigator.language || 'en']) {
      const l = String(raw);
      if (S[l]) return l;
      const base = l.split('-')[0];
      if (base === 'zh') return /Hant|TW|HK|MO/i.test(l) ? 'zh-Hant' : 'zh-Hans';
      if (base === 'pt') return 'pt-BR';
      if (S[base]) return base;
    }
    return 'en';
  };
  const lang = pick();
  const T = S[lang];
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const style = el('style');
  style.textContent = '#aktar-feedback{max-width:720px;margin:28px auto 40px;padding:0 16px;font:15px/1.5 var(--ui,system-ui,sans-serif);color:var(--ink,#111)}' +
    '#aktar-feedback .af-r{display:flex;flex-wrap:wrap;gap:8px;margin-bottom:20px}' +
    '#aktar-feedback .af-r button{font:inherit;border:1px solid var(--line,#ddd);background:var(--surf,#fff);color:inherit;border-radius:999px;padding:4px 12px;cursor:pointer}' +
    '#aktar-feedback .af-r button[aria-pressed=true]{border-color:var(--acc,#2563eb)}' +
    '#aktar-feedback h2{font-size:17px;margin:0 0 12px}' +
    '#aktar-feedback .af-c{border-top:1px solid var(--line,#ddd);padding:10px 0}' +
    '#aktar-feedback .af-m{color:var(--muted,#666);font-size:13px}' +
    '#aktar-feedback .af-b{white-space:pre-wrap;overflow-wrap:anywhere;margin-top:2px}' +
    '#aktar-feedback form{display:grid;gap:8px;margin-top:14px}' +
    '#aktar-feedback input,#aktar-feedback textarea{font:inherit;color:inherit;background:var(--surf,#fff);border:1px solid var(--line,#ddd);border-radius:8px;padding:8px 10px}' +
    '#aktar-feedback textarea{min-height:84px;resize:vertical}' +
    '#aktar-feedback .af-s{justify-self:start;font:inherit;border:0;border-radius:8px;padding:8px 16px;background:var(--acc,#2563eb);color:var(--on-acc,#fff);cursor:pointer}' +
    '#aktar-feedback .af-s:disabled{opacity:.6;cursor:default}' +
    '#aktar-feedback .af-e{color:var(--bad,#b91c1c);font-size:13px}' +
    '#aktar-feedback .af-h{position:absolute;left:-9999px;width:1px;height:1px;overflow:hidden}';
  document.head.appendChild(style);
  const api = '/_aktar/v1/feedback';
  const post = (path, body) => fetch(api + path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const when = (at) => { try { return new Date(at * 1000).toLocaleString(lang, { dateStyle: 'medium', timeStyle: 'short' }); } catch (e) { return ''; } };
  const commentNode = (c) => {
    const box = el('div', 'af-c');
    const meta = el('div', 'af-m');
    meta.textContent = (c.name || T[6]) + ' \\u00b7 ' + when(c.at);
    box.appendChild(meta);
    box.appendChild(el('div', 'af-b', c.body));
    return box;
  };
  fetch(api + '?page=' + encodeURIComponent(page)).then((r) => (r.ok ? r.json() : null)).then((data) => {
    if (!data) return;
    if (data.reactions) {
      const bar = el('div', 'af-r');
      const counts = data.reactions;
      for (const emoji of data.emoji || []) {
        const b = el('button');
        b.type = 'button';
        b.setAttribute('aria-pressed', 'false');
        const paint = () => { b.textContent = emoji + (counts[emoji] ? ' ' + counts[emoji] : ''); };
        paint();
        b.addEventListener('click', () => {
          if (b.getAttribute('aria-pressed') === 'true') return;
          b.setAttribute('aria-pressed', 'true');
          post('/reaction', { page, emoji }).then((r) => (r.ok ? r.json() : null)).then((res) => {
            if (res && res.reactions) { Object.assign(counts, res.reactions); paint(); }
          }).catch(() => {});
        });
        bar.appendChild(b);
      }
      root.appendChild(bar);
    }
    if (!data.comments) return;
    root.appendChild(el('h2', null, T[0]));
    const list = el('div');
    const empty = el('div', 'af-m', T[4]);
    if (data.comments.length === 0) list.appendChild(empty);
    for (const c of data.comments) list.appendChild(commentNode(c));
    root.appendChild(list);
    const form = el('form');
    const name = el('input');
    name.maxLength = 40; name.placeholder = T[1]; name.setAttribute('aria-label', T[1]); name.autocomplete = 'nickname';
    const body = el('textarea');
    body.maxLength = 1000; body.required = true; body.placeholder = T[2]; body.setAttribute('aria-label', T[2]);
    const trap = el('input', 'af-h');
    trap.name = 'website'; trap.tabIndex = -1; trap.autocomplete = 'off'; trap.setAttribute('aria-hidden', 'true');
    const note = el('div', 'af-e');
    const send = el('button', 'af-s', T[3]);
    send.type = 'submit';
    form.append(name, body, trap);
    let token = '';
    let widget = null;
    if (data.turnstileSiteKey) {
      const box = el('div');
      form.appendChild(box);
      window.aktarTurnstileReady = () => {
        widget = window.turnstile.render(box, { sitekey: data.turnstileSiteKey, language: lang.toLowerCase(), callback: (t) => { token = t; } });
      };
      const s = document.createElement('script');
      s.src = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=aktarTurnstileReady';
      s.async = true;
      document.head.appendChild(s);
    }
    form.append(note, send);
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      note.textContent = '';
      send.disabled = true;
      post('/comment', { page, name: name.value, body: body.value, turnstile: token, website: trap.value })
        .then((r) => r.json().then((res) => ({ status: r.status, res })))
        .then(({ status, res }) => {
          if (status === 201 && res.comment) {
            if (empty.parentNode) empty.remove();
            list.appendChild(commentNode(res.comment));
            body.value = '';
          } else if (status !== 200) {
            note.textContent = status === 429 ? T[7] : T[5];
          }
        })
        .catch(() => { note.textContent = T[5]; })
        .finally(() => {
          send.disabled = false;
          token = '';
          if (widget !== null && window.turnstile) window.turnstile.reset(widget);
        });
    });
    root.appendChild(form);
  }).catch(() => {});
})();
`;

// src/feedback.ts
var EMOJI = ["\u{1F44D}", "\u2764\uFE0F", "\u{1F602}", "\u{1F389}", "\u{1F62E}", "\u{1F440}"];
var MAX_NAME = 40;
var MAX_BODY = 1e3;
var MAX_COMMENTS_PER_PAGE = 500;
var COMMENTS_PER_WINDOW = 5;
async function pageSettings(env, page) {
  return env.DB.prepare(`SELECT * FROM pages WHERE page = ?`).bind(page).first();
}
async function setPage(env, page, comments, reactions) {
  if (!comments && !reactions) {
    await env.DB.prepare(`DELETE FROM pages WHERE page = ?`).bind(page).run();
    return;
  }
  await env.DB.prepare(
    `INSERT INTO pages (page, comments, reactions) VALUES (?, ?, ?)
     ON CONFLICT (page) DO UPDATE SET comments = excluded.comments, reactions = excluded.reactions`
  ).bind(page, comments ? 1 : 0, reactions ? 1 : 0).run();
}
async function visitor(env, request) {
  const ip = request.headers.get("cf-connecting-ip") ?? "";
  const day = Math.floor(Date.now() / 864e5);
  return hex(await sha256(`${env.EDGE_KEY}|visitor|${day}|${ip}`)).slice(0, 32);
}
async function recentActions(env, hash2, action, since) {
  const row = await env.DB.prepare(`SELECT COUNT(*) AS n FROM visitors WHERE hash = ? AND action = ? AND at > ?`).bind(hash2, action, since).first();
  return row?.n ?? 0;
}
async function remember(env, hash2, action) {
  const at = now();
  await env.DB.batch([
    env.DB.prepare(`INSERT INTO visitors (hash, action, at) VALUES (?, ?, ?)`).bind(hash2, action, at),
    env.DB.prepare(`DELETE FROM visitors WHERE at < ?`).bind(at - 2 * 86400)
  ]);
}
var commentsQuery = (env, page, limit) => env.DB.prepare(`SELECT id, name, body, at FROM comments WHERE page = ? ORDER BY id DESC LIMIT ?`).bind(page, limit);
var reactionsQuery = (env, page) => env.DB.prepare(`SELECT emoji, count FROM reactions WHERE page = ?`).bind(page);
async function listComments(env, page, limit = 200) {
  const { results } = await commentsQuery(env, page, limit).all();
  return (results ?? []).reverse();
}
async function reactionCounts(env, page) {
  const { results } = await reactionsQuery(env, page).all();
  return countsOf(results ?? []);
}
function countsOf(rows) {
  const out = {};
  for (const row of rows) if (row.count > 0) out[row.emoji] = row.count;
  return out;
}
async function getFeedback(env, url) {
  const page = url.searchParams.get("page") ?? "";
  if (!page) return error(404, "Comments are off for this page.");
  const [pages, comments, reactions, meta] = await env.DB.batch([
    env.DB.prepare(`SELECT * FROM pages WHERE page = ?`).bind(page),
    commentsQuery(env, page, 200),
    reactionsQuery(env, page),
    env.DB.prepare(`SELECT k, v FROM meta`)
  ]);
  const settings = pages.results?.[0];
  if (!settings) return error(404, "Comments are off for this page.");
  primeConfig(meta.results ?? []);
  const config = await readConfig(env);
  return json({
    comments: settings.comments === 1 ? (comments.results ?? []).reverse() : null,
    reactions: settings.reactions === 1 ? countsOf(reactions.results ?? []) : null,
    emoji: EMOJI,
    turnstileSiteKey: settings.comments === 1 && config.hasTurnstileSecret ? config.turnstileSiteKey : null
  });
}
async function turnstileOK(env, token, request) {
  const secret = await turnstileSecret(env);
  if (!secret) return true;
  if (typeof token !== "string" || token.length === 0 || token.length > 2048) return false;
  const form = new FormData();
  form.append("secret", secret);
  form.append("response", token);
  const ip = request.headers.get("cf-connecting-ip");
  if (ip) form.append("remoteip", ip);
  try {
    const response = await fetch("https://challenges.cloudflare.com/turnstile/v0/siteverify", { method: "POST", body: form });
    const outcome = await response.json();
    return outcome.success === true;
  } catch {
    return false;
  }
}
function sameOrigin(request, url) {
  const origin = request.headers.get("origin");
  return origin === null || origin === url.origin;
}
async function postComment(env, request, url, ctx) {
  if (!sameOrigin(request, url)) return error(403, "Wrong origin.");
  const input = await readJSON(request, 16e3);
  if (!input || typeof input.page !== "string") return error(400, "Bad request.");
  const settings = await pageSettings(env, input.page);
  if (!settings || settings.comments !== 1) return error(404, "Comments are off for this page.");
  if (input.website) return json({ ok: true });
  const name = String(input.name ?? "").replace(/\s+/g, " ").trim().slice(0, MAX_NAME);
  const body = String(input.body ?? "").replace(/\r\n?/g, "\n").trim();
  if (body.length === 0 || body.length > MAX_BODY) return error(400, `A comment is 1 to ${MAX_BODY} characters.`);
  const hash2 = await visitor(env, request);
  if (await recentActions(env, hash2, "comment", now() - 600) >= COMMENTS_PER_WINDOW) return error(429, "Too many comments. Try again later.");
  if (!await turnstileOK(env, input.turnstile, request)) return error(403, "The check didn\u2019t pass. Try again.");
  const total = await env.DB.prepare(`SELECT COUNT(*) AS n FROM comments WHERE page = ?`).bind(input.page).first();
  if ((total?.n ?? 0) >= MAX_COMMENTS_PER_PAGE) return error(409, "This page has reached its comment limit.");
  const row = await env.DB.prepare(`INSERT INTO comments (page, name, body, at) VALUES (?, ?, ?, ?) RETURNING id, name, body, at`).bind(input.page, name, body, now()).first();
  await remember(env, hash2, "comment");
  ctx.waitUntil(addEvent(env, "comment", input.page, request.cf?.country ?? null, body.slice(0, 140)));
  return json({ ok: true, comment: row }, 201);
}
async function postReaction(env, request, url) {
  if (!sameOrigin(request, url)) return error(403, "Wrong origin.");
  const input = await readJSON(request, 4e3);
  if (!input || typeof input.page !== "string" || typeof input.emoji !== "string" || !EMOJI.includes(input.emoji)) return error(400, "Bad request.");
  const settings = await pageSettings(env, input.page);
  if (!settings || settings.reactions !== 1) return error(404, "Reactions are off for this page.");
  const hash2 = await visitor(env, request);
  const action = `react:${input.page}:${input.emoji}`;
  if (await recentActions(env, hash2, action, now() - 86400) === 0) {
    await env.DB.prepare(
      `INSERT INTO reactions (page, emoji, count) VALUES (?, ?, 1) ON CONFLICT (page, emoji) DO UPDATE SET count = count + 1`
    ).bind(input.page, input.emoji).run();
    await remember(env, hash2, action);
  }
  return json({ ok: true, reactions: await reactionCounts(env, input.page) });
}
function widgetScript() {
  return new Response(WIDGET_JS, {
    headers: { "content-type": "text/javascript; charset=utf-8", "cache-control": "public, max-age=300", "x-content-type-options": "nosniff" }
  });
}
function inject(response, page, settings, turnstile) {
  const attrs = `data-page="${escapeAttr(page)}" data-comments="${settings.comments}" data-reactions="${settings.reactions}"`;
  return new HTMLRewriter().on('meta[http-equiv="Content-Security-Policy"]', {
    element(element) {
      const csp = element.getAttribute("content") ?? "";
      element.setAttribute("content", widenCSP(csp, turnstile));
    }
  }).on("body", {
    element(element) {
      element.append(`<div id="aktar-feedback" ${attrs}></div><script src="/_aktar/v1/feedback.js" defer></script>`, { html: true });
    }
  }).transform(response);
}
function widenCSP(csp, turnstile) {
  const extra = turnstile ? `'self' https://challenges.cloudflare.com` : `'self'`;
  return csp.split(";").map((part) => {
    const trimmed = part.trim();
    if (/^script-src\s/.test(trimmed)) return ` ${trimmed} ${extra}`;
    return part;
  }).join(";").trim();
}
function escapeAttr(value) {
  return value.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}

// src/limits.ts
var MAX_DOWNLOADS = 100;
function describeLimit(row) {
  return {
    key: row.key,
    max: row.max,
    used: row.used,
    remaining: Math.max(0, row.max - row.used),
    deleteFile: row.delete_file === 1,
    createdAt: row.created_at,
    doneAt: row.done_at
  };
}
function isLimitedKey(key) {
  return key.startsWith(LIMITED_PREFIX);
}
function isNestedLimitedKey(key) {
  return key.includes(`/${LIMITED_PREFIX}`);
}
async function getLimit(env, key) {
  return env.DB.prepare(`SELECT * FROM limits WHERE key = ?`).bind(key).first();
}
function validateLimit(input) {
  if (typeof input.key !== "string" || !isLimitedKey(input.key)) return `key must start with ${LIMITED_PREFIX}`;
  if (typeof input.max !== "number" || !Number.isInteger(input.max) || input.max < 1 || input.max > MAX_DOWNLOADS) return `max must be 1 to ${MAX_DOWNLOADS}`;
  return null;
}
async function putLimit(env, key, max, deleteFile) {
  const row = await env.DB.prepare(
    `INSERT INTO limits (key, max, used, delete_file, created_at) VALUES (?, ?, 0, ?, ?)
     ON CONFLICT (key) DO UPDATE SET max = excluded.max, delete_file = excluded.delete_file,
       done_at = CASE WHEN limits.used < excluded.max THEN NULL ELSE limits.done_at END
     RETURNING *`
  ).bind(key, max, deleteFile ? 1 : 0, now()).first();
  return row;
}
async function deleteLimit(env, key) {
  await env.DB.prepare(`DELETE FROM limits WHERE key = ?`).bind(key).run();
}
async function takeDownload(env, key) {
  return env.DB.prepare(
    `UPDATE limits SET used = used + 1, done_at = CASE WHEN used + 1 >= max THEN ?2 ELSE NULL END
     WHERE key = ?1 AND used < max RETURNING *`
  ).bind(key, now()).first();
}

// node_modules/.pnpm/aws4fetch@1.0.20/node_modules/aws4fetch/dist/aws4fetch.esm.mjs
/**
 * @license MIT <https://opensource.org/licenses/MIT>
 * @copyright Michael Hart 2024
 */
var encoder2 = new TextEncoder();
var HOST_SERVICES = {
  appstream2: "appstream",
  cloudhsmv2: "cloudhsm",
  email: "ses",
  marketplace: "aws-marketplace",
  mobile: "AWSMobileHubService",
  pinpoint: "mobiletargeting",
  queue: "sqs",
  "git-codecommit": "codecommit",
  "mturk-requester-sandbox": "mturk-requester",
  "personalize-runtime": "personalize"
};
var UNSIGNABLE_HEADERS = /* @__PURE__ */ new Set([
  "authorization",
  "content-type",
  "content-length",
  "user-agent",
  "presigned-expires",
  "expect",
  "x-amzn-trace-id",
  "range",
  "connection"
]);
var AwsClient = class {
  constructor({ accessKeyId, secretAccessKey, sessionToken, service, region, cache: cache3, retries, initRetryMs }) {
    if (accessKeyId == null) throw new TypeError("accessKeyId is a required option");
    if (secretAccessKey == null) throw new TypeError("secretAccessKey is a required option");
    this.accessKeyId = accessKeyId;
    this.secretAccessKey = secretAccessKey;
    this.sessionToken = sessionToken;
    this.service = service;
    this.region = region;
    this.cache = cache3 || /* @__PURE__ */ new Map();
    this.retries = retries != null ? retries : 10;
    this.initRetryMs = initRetryMs || 50;
  }
  async sign(input, init) {
    if (input instanceof Request) {
      const { method, url, headers, body } = input;
      init = Object.assign({ method, url, headers }, init);
      if (init.body == null && headers.has("Content-Type")) {
        init.body = body != null && headers.has("X-Amz-Content-Sha256") ? body : await input.clone().arrayBuffer();
      }
      input = url;
    }
    const signer = new AwsV4Signer(Object.assign({ url: input.toString() }, init, this, init && init.aws));
    const signed = Object.assign({}, init, await signer.sign());
    delete signed.aws;
    try {
      return new Request(signed.url.toString(), signed);
    } catch (e) {
      if (e instanceof TypeError) {
        return new Request(signed.url.toString(), Object.assign({ duplex: "half" }, signed));
      }
      throw e;
    }
  }
  async fetch(input, init) {
    for (let i = 0; i <= this.retries; i++) {
      const fetched = fetch(await this.sign(input, init));
      if (i === this.retries) {
        return fetched;
      }
      const res = await fetched;
      if (res.status < 500 && res.status !== 429) {
        return res;
      }
      await new Promise((resolve) => setTimeout(resolve, Math.random() * this.initRetryMs * Math.pow(2, i)));
    }
    throw new Error("An unknown error occurred, ensure retries is not negative");
  }
};
var AwsV4Signer = class {
  constructor({ method, url, headers, body, accessKeyId, secretAccessKey, sessionToken, service, region, cache: cache3, datetime, signQuery, appendSessionToken, allHeaders, singleEncode }) {
    if (url == null) throw new TypeError("url is a required option");
    if (accessKeyId == null) throw new TypeError("accessKeyId is a required option");
    if (secretAccessKey == null) throw new TypeError("secretAccessKey is a required option");
    this.method = method || (body ? "POST" : "GET");
    this.url = new URL(url);
    this.headers = new Headers(headers || {});
    this.body = body;
    this.accessKeyId = accessKeyId;
    this.secretAccessKey = secretAccessKey;
    this.sessionToken = sessionToken;
    let guessedService, guessedRegion;
    if (!service || !region) {
      [guessedService, guessedRegion] = guessServiceRegion(this.url, this.headers);
    }
    this.service = service || guessedService || "";
    this.region = region || guessedRegion || "us-east-1";
    this.cache = cache3 || /* @__PURE__ */ new Map();
    this.datetime = datetime || (/* @__PURE__ */ new Date()).toISOString().replace(/[:-]|\.\d{3}/g, "");
    this.signQuery = signQuery;
    this.appendSessionToken = appendSessionToken || this.service === "iotdevicegateway";
    this.headers.delete("Host");
    if (this.service === "s3" && !this.signQuery && !this.headers.has("X-Amz-Content-Sha256")) {
      this.headers.set("X-Amz-Content-Sha256", "UNSIGNED-PAYLOAD");
    }
    const params = this.signQuery ? this.url.searchParams : this.headers;
    params.set("X-Amz-Date", this.datetime);
    if (this.sessionToken && !this.appendSessionToken) {
      params.set("X-Amz-Security-Token", this.sessionToken);
    }
    this.signableHeaders = ["host", ...this.headers.keys()].filter((header) => allHeaders || !UNSIGNABLE_HEADERS.has(header)).sort();
    this.signedHeaders = this.signableHeaders.join(";");
    this.canonicalHeaders = this.signableHeaders.map((header) => header + ":" + (header === "host" ? this.url.host : (this.headers.get(header) || "").replace(/\s+/g, " "))).join("\n");
    this.credentialString = [this.datetime.slice(0, 8), this.region, this.service, "aws4_request"].join("/");
    if (this.signQuery) {
      if (this.service === "s3" && !params.has("X-Amz-Expires")) {
        params.set("X-Amz-Expires", "86400");
      }
      params.set("X-Amz-Algorithm", "AWS4-HMAC-SHA256");
      params.set("X-Amz-Credential", this.accessKeyId + "/" + this.credentialString);
      params.set("X-Amz-SignedHeaders", this.signedHeaders);
    }
    if (this.service === "s3") {
      try {
        this.encodedPath = decodeURIComponent(this.url.pathname.replace(/\+/g, " "));
      } catch (e) {
        this.encodedPath = this.url.pathname;
      }
    } else {
      this.encodedPath = this.url.pathname.replace(/\/+/g, "/");
    }
    if (!singleEncode) {
      this.encodedPath = encodeURIComponent(this.encodedPath).replace(/%2F/g, "/");
    }
    this.encodedPath = encodeRfc3986(this.encodedPath);
    const seenKeys = /* @__PURE__ */ new Set();
    this.encodedSearch = [...this.url.searchParams].filter(([k]) => {
      if (!k) return false;
      if (this.service === "s3") {
        if (seenKeys.has(k)) return false;
        seenKeys.add(k);
      }
      return true;
    }).map((pair) => pair.map((p) => encodeRfc3986(encodeURIComponent(p)))).sort(([k1, v1], [k2, v2]) => k1 < k2 ? -1 : k1 > k2 ? 1 : v1 < v2 ? -1 : v1 > v2 ? 1 : 0).map((pair) => pair.join("=")).join("&");
  }
  async sign() {
    if (this.signQuery) {
      this.url.searchParams.set("X-Amz-Signature", await this.signature());
      if (this.sessionToken && this.appendSessionToken) {
        this.url.searchParams.set("X-Amz-Security-Token", this.sessionToken);
      }
    } else {
      this.headers.set("Authorization", await this.authHeader());
    }
    return {
      method: this.method,
      url: this.url,
      headers: this.headers,
      body: this.body
    };
  }
  async authHeader() {
    return [
      "AWS4-HMAC-SHA256 Credential=" + this.accessKeyId + "/" + this.credentialString,
      "SignedHeaders=" + this.signedHeaders,
      "Signature=" + await this.signature()
    ].join(", ");
  }
  async signature() {
    const date = this.datetime.slice(0, 8);
    const cacheKey = [this.secretAccessKey, date, this.region, this.service].join();
    let kCredentials = this.cache.get(cacheKey);
    if (!kCredentials) {
      const kDate = await hmac2("AWS4" + this.secretAccessKey, date);
      const kRegion = await hmac2(kDate, this.region);
      const kService = await hmac2(kRegion, this.service);
      kCredentials = await hmac2(kService, "aws4_request");
      this.cache.set(cacheKey, kCredentials);
    }
    return buf2hex(await hmac2(kCredentials, await this.stringToSign()));
  }
  async stringToSign() {
    return [
      "AWS4-HMAC-SHA256",
      this.datetime,
      this.credentialString,
      buf2hex(await hash(await this.canonicalString()))
    ].join("\n");
  }
  async canonicalString() {
    return [
      this.method.toUpperCase(),
      this.encodedPath,
      this.encodedSearch,
      this.canonicalHeaders + "\n",
      this.signedHeaders,
      await this.hexBodyHash()
    ].join("\n");
  }
  async hexBodyHash() {
    let hashHeader = this.headers.get("X-Amz-Content-Sha256") || (this.service === "s3" && this.signQuery ? "UNSIGNED-PAYLOAD" : null);
    if (hashHeader == null) {
      if (this.body && typeof this.body !== "string" && !("byteLength" in this.body)) {
        throw new Error("body must be a string, ArrayBuffer or ArrayBufferView, unless you include the X-Amz-Content-Sha256 header");
      }
      hashHeader = buf2hex(await hash(this.body || ""));
    }
    return hashHeader;
  }
};
async function hmac2(key, string) {
  const cryptoKey = await crypto.subtle.importKey(
    "raw",
    typeof key === "string" ? encoder2.encode(key) : key,
    { name: "HMAC", hash: { name: "SHA-256" } },
    false,
    ["sign"]
  );
  return crypto.subtle.sign("HMAC", cryptoKey, encoder2.encode(string));
}
async function hash(content) {
  return crypto.subtle.digest("SHA-256", typeof content === "string" ? encoder2.encode(content) : content);
}
var HEX_CHARS = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "a", "b", "c", "d", "e", "f"];
function buf2hex(arrayBuffer) {
  const buffer = new Uint8Array(arrayBuffer);
  let out = "";
  for (let idx = 0; idx < buffer.length; idx++) {
    const n = buffer[idx];
    out += HEX_CHARS[n >>> 4 & 15];
    out += HEX_CHARS[n & 15];
  }
  return out;
}
function encodeRfc3986(urlEncodedStr) {
  return urlEncodedStr.replace(/[!'()*]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());
}
function guessServiceRegion(url, headers) {
  const { hostname, pathname } = url;
  if (hostname.endsWith(".on.aws")) {
    const match2 = hostname.match(/^[^.]{1,63}\.lambda-url\.([^.]{1,63})\.on\.aws$/);
    return match2 != null ? ["lambda", match2[1] || ""] : ["", ""];
  }
  if (hostname.endsWith(".r2.cloudflarestorage.com")) {
    return ["s3", "auto"];
  }
  if (hostname.endsWith(".backblazeb2.com")) {
    const match2 = hostname.match(/^(?:[^.]{1,63}\.)?s3\.([^.]{1,63})\.backblazeb2\.com$/);
    return match2 != null ? ["s3", match2[1] || ""] : ["", ""];
  }
  const match = hostname.replace("dualstack.", "").match(/([^.]{1,63})\.(?:([^.]{0,63})\.)?amazonaws\.com(?:\.cn)?$/);
  let service = match && match[1] || "";
  let region = match && match[2];
  if (region === "us-gov") {
    region = "us-gov-west-1";
  } else if (region === "s3" || region === "s3-accelerate") {
    region = "us-east-1";
    service = "s3";
  } else if (service === "iot") {
    if (hostname.startsWith("iot.")) {
      service = "execute-api";
    } else if (hostname.startsWith("data.jobs.iot.")) {
      service = "iot-jobs-data";
    } else {
      service = pathname === "/mqtt" ? "iotdevicegateway" : "iotdata";
    }
  } else if (service === "autoscaling") {
    const targetPrefix = (headers.get("X-Amz-Target") || "").split(".")[0];
    if (targetPrefix === "AnyScaleFrontendService") {
      service = "application-autoscaling";
    } else if (targetPrefix === "AnyScaleScalingPlannerFrontendService") {
      service = "autoscaling-plans";
    }
  } else if (region == null && service.startsWith("s3-")) {
    region = service.slice(3).replace(/^fips-|^external-1/, "");
    service = "s3";
  } else if (service.endsWith("-fips")) {
    service = service.slice(0, -5);
  } else if (region && /-\d$/.test(service) && !/-\d$/.test(region)) {
    [service, region] = [region, service];
  }
  return [HOST_SERVICES[service] || service, region || ""];
}

// src/origins.ts
function describe(row) {
  return row.kind === "r2" ? { id: row.id, kind: "r2" } : {
    id: row.id,
    kind: "s3",
    endpoint: row.endpoint,
    bucket: row.bucket,
    region: row.region,
    pathStyle: row.path_style === 1,
    accessKeyId: row.access_key_id,
    hasSecret: !!row.secret_sealed
  };
}
var cache2 = null;
var FRESH_MS = 3e4;
var USABLE_MS = 5 * 6e4;
var RETRY_MS = 5e3;
var refreshedAt = 0;
function clearOriginCache() {
  cache2 = null;
}
function primeOrigins(rows) {
  cache2 = { at: Date.now(), rows };
  return rows;
}
async function listOrigins(env) {
  if (cache2 && Date.now() - cache2.at < FRESH_MS) return cache2.rows;
  return readOrigins(env);
}
async function readOrigins(env) {
  const { results } = await env.DB.prepare(`SELECT * FROM origins ORDER BY position`).all();
  return primeOrigins(results ?? []);
}
async function activeOrigins(env) {
  return withDefault(env, await listOrigins(env));
}
function withDefault(env, rows) {
  if (rows.length > 0) return rows;
  return env.BUCKET ? [{ id: "r2", position: 0, kind: "r2", endpoint: null, bucket: null, region: null, path_style: 0, access_key_id: null, secret_sealed: null }] : [];
}
var ENDPOINT = /^(https:\/\/[^/\s]+|http:\/\/(127\.0\.0\.1|localhost)(:\d+)?)\/?$/;
function validateOrigins(input) {
  if (!Array.isArray(input) || input.length === 0 || input.length > 4) return "origins must be a list of 1 to 4 entries";
  const ids = /* @__PURE__ */ new Set();
  for (const item of input) {
    if (!item || item.kind !== "r2" && item.kind !== "s3") return "kind must be r2 or s3";
    const id = item.id ?? item.kind;
    if (!/^[a-z0-9-]{1,40}$/.test(id)) return "id must be 1 to 40 lowercase letters, digits or hyphens";
    if (ids.has(id)) return "ids must be unique";
    ids.add(id);
    if (item.kind === "s3") {
      if (typeof item.endpoint !== "string" || !ENDPOINT.test(item.endpoint)) return "endpoint must be an https origin";
      if (typeof item.bucket !== "string" || item.bucket.length === 0) return "bucket is required";
      if (typeof item.accessKeyId !== "string" || item.accessKeyId.length === 0) return "accessKeyId is required";
    }
  }
  return null;
}
async function replaceOrigins(env, input) {
  const existing = new Map((await listOrigins(env)).map((row) => [row.id, row]));
  const statements = [env.DB.prepare(`DELETE FROM origins`)];
  for (const [position, item] of input.entries()) {
    const id = item.id ?? item.kind;
    if (item.kind === "r2") {
      if (!env.BUCKET) return "This Worker has no R2 bucket binding";
      statements.push(env.DB.prepare(`INSERT INTO origins (id, position, kind) VALUES (?, ?, 'r2')`).bind(id, position));
      continue;
    }
    let sealed = null;
    if (typeof item.secretAccessKey === "string" && item.secretAccessKey.length > 0) {
      sealed = await seal(env.EDGE_KEY, item.secretAccessKey);
    } else {
      sealed = existing.get(id)?.secret_sealed ?? null;
    }
    if (!sealed) return `secretAccessKey is required for ${id}`;
    statements.push(
      env.DB.prepare(
        `INSERT INTO origins (id, position, kind, endpoint, bucket, region, path_style, access_key_id, secret_sealed)
         VALUES (?, ?, 's3', ?, ?, ?, ?, ?, ?)`
      ).bind(id, position, item.endpoint.replace(/\/$/, ""), item.bucket, item.region || "auto", item.pathStyle ? 1 : 0, item.accessKeyId, sealed)
    );
  }
  await env.DB.batch(statements);
  clearOriginCache();
  return null;
}
var PASS_HEADERS = ["content-type", "content-length", "content-range", "content-disposition", "content-encoding", "content-language", "cache-control", "etag", "last-modified", "accept-ranges", "expires"];
function read(env, origin, key, request, method) {
  return origin.kind === "r2" ? fromR2(env, key, request, method) : fromS3(env, origin, key, request, method);
}
function samePlace(a, b) {
  if (a.kind === "r2" || b.kind === "r2") return a.kind === b.kind;
  return JSON.stringify({ ...a, position: 0 }) === JSON.stringify({ ...b, position: 0 });
}
async function fetchObject(env, key, request, method, options) {
  const known = cache2;
  const guess = withDefault(env, known?.rows ?? [])[0];
  const early = guess && read(env, guess, key, request, method);
  early?.catch(() => {
  });
  let used = false;
  const firstOf = async (origins) => {
    for (const origin of origins) {
      const isGuess = !!guess && samePlace(origin, guess);
      const found = await (isGuess ? early : read(env, origin, key, request, method));
      if (found) {
        used = isGuess;
        return { ...found, origin: origin.id };
      }
    }
    return null;
  };
  try {
    let failure = null;
    if (options.lastKnown && known && !options.allowed) {
      const age = Date.now() - known.at;
      if (age >= FRESH_MS && age < USABLE_MS) {
        if (Date.now() - refreshedAt >= RETRY_MS) {
          refreshedAt = Date.now();
          options.lastKnown.waitUntil(options.ready.then(() => readOrigins(env)).then(() => {
          }, () => {
          }));
        }
        const found2 = await firstOf(withDefault(env, known.rows));
        if (found2) return found2;
      }
    }
    const list = options.ready.then(() => activeOrigins(env)).catch((cause) => {
      if (!options.lastKnown || !known) throw cause;
      failure = cause;
      return withDefault(env, known.rows);
    });
    const [allowed, origins] = await Promise.all([options.allowed ?? true, list]);
    if (!allowed) return null;
    const found = await firstOf(origins);
    if (found) return found;
    if (failure) throw failure;
    return null;
  } finally {
    if (!used) void early?.then((found) => found?.body?.cancel()).catch(() => {
    });
  }
}
async function fromR2(env, key, request, method) {
  if (!env.BUCKET) return null;
  const headers = new Headers();
  if (method === "HEAD") {
    const object2 = await env.BUCKET.head(key);
    if (!object2) return null;
    object2.writeHttpMetadata(headers);
    headers.set("etag", object2.httpEtag);
    headers.set("content-length", String(object2.size));
    headers.set("last-modified", object2.uploaded.toUTCString());
    headers.set("accept-ranges", "bytes");
    return { status: 200, headers, body: null };
  }
  const object = await env.BUCKET.get(key, { range: request.headers, onlyIf: request.headers });
  if (!object) return null;
  object.writeHttpMetadata(headers);
  headers.set("etag", object.httpEtag);
  headers.set("last-modified", object.uploaded.toUTCString());
  headers.set("accept-ranges", "bytes");
  if (!("body" in object)) {
    const conditional = request.headers.has("if-none-match") || request.headers.has("if-modified-since");
    return { status: conditional ? 304 : 412, headers, body: null };
  }
  const range = object.range;
  if (range && request.headers.has("range")) {
    const offset = range.suffix !== void 0 ? object.size - range.suffix : range.offset ?? 0;
    const length = range.suffix !== void 0 ? range.suffix : range.length ?? object.size - offset;
    headers.set("content-range", `bytes ${offset}-${offset + length - 1}/${object.size}`);
    headers.set("content-length", String(length));
    return { status: 206, headers, body: object.body };
  }
  headers.set("content-length", String(object.size));
  return { status: 200, headers, body: object.body };
}
async function s3Target(env, origin, key) {
  const secret = origin.secret_sealed ? await unseal(env.EDGE_KEY, origin.secret_sealed) : null;
  if (!secret || !origin.endpoint || !origin.bucket || !origin.access_key_id) return null;
  const client = new AwsClient({ accessKeyId: origin.access_key_id, secretAccessKey: secret, service: "s3", region: origin.region || "auto" });
  const path = key.split("/").map(encodeURIComponent).join("/");
  const base = new URL(origin.endpoint);
  const url = origin.path_style === 1 ? `${base.origin}/${origin.bucket}/${path}` : `${base.protocol}//${origin.bucket}.${base.host}/${path}`;
  return { client, url };
}
async function fromS3(env, origin, key, request, method) {
  const target = await s3Target(env, origin, key);
  if (!target) return null;
  const { client, url } = target;
  const headers = {};
  for (const name of ["range", "if-none-match", "if-modified-since", "if-match", "if-unmodified-since"]) {
    const value = request.headers.get(name);
    if (value) headers[name] = value;
  }
  let response;
  try {
    response = await client.fetch(url, { method, headers });
  } catch {
    return null;
  }
  if (response.status === 404 || response.status === 403 || response.status >= 500) {
    await response.body?.cancel();
    return null;
  }
  const out = new Headers();
  for (const name of PASS_HEADERS) {
    const value = response.headers.get(name);
    if (value) out.set(name, value);
  }
  return { status: response.status, headers: out, body: method === "HEAD" ? null : response.body };
}
async function deleteObject(env, key) {
  for (const origin of await activeOrigins(env)) {
    if (origin.kind === "r2") {
      await env.BUCKET?.delete(key);
      continue;
    }
    const target = await s3Target(env, origin, key);
    if (!target) continue;
    try {
      const response = await target.client.fetch(target.url, { method: "DELETE" });
      await response.body?.cancel();
    } catch {
    }
  }
}

// src/redirects.ts
function normalizePath(path) {
  let value = path.trim();
  if (value === "") return null;
  try {
    if (/^https?:\/\//i.test(value)) value = new URL(value).pathname;
  } catch {
    return null;
  }
  value = value.split(/[?#]/)[0];
  if (!value.startsWith("/")) value = "/" + value;
  if (value.length > 1024 || value === "/") return null;
  return value;
}
function validTarget(target) {
  if (target.startsWith("/") && !target.startsWith("//")) return target.length <= 2048;
  try {
    const url = new URL(target);
    return url.protocol === "https:" && target.length <= 2048;
  } catch {
    return false;
  }
}
async function findRedirect(env, host, path) {
  const normalized = normalizePath(path);
  if (!normalized) return null;
  const row = await env.DB.prepare(
    `SELECT target FROM redirects WHERE path = ? AND host IN (?, '') ORDER BY host DESC LIMIT 1`
  ).bind(normalized, host.toLowerCase()).first();
  return row?.target ?? null;
}

// src/schema.ts
var SCHEMA = 1;
var V1 = [
  `CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL)`,
  // Counts per object key. first_at is the first counted (non-bot) request.
  `CREATE TABLE IF NOT EXISTS stats (
     key TEXT PRIMARY KEY,
     views INTEGER NOT NULL DEFAULT 0,
     downloads INTEGER NOT NULL DEFAULT 0,
     bots INTEGER NOT NULL DEFAULT 0,
     first_at INTEGER,
     last_at INTEGER
   )`,
  // What the apps pull when they open (and what ntfy / a webhook gets).
  `CREATE TABLE IF NOT EXISTS events (
     id INTEGER PRIMARY KEY AUTOINCREMENT,
     kind TEXT NOT NULL,
     key TEXT NOT NULL,
     at INTEGER NOT NULL,
     country TEXT,
     detail TEXT
   )`,
  // Download limits (E2).
  `CREATE TABLE IF NOT EXISTS limits (
     key TEXT PRIMARY KEY,
     max INTEGER NOT NULL,
     used INTEGER NOT NULL DEFAULT 0,
     delete_file INTEGER NOT NULL DEFAULT 1,
     created_at INTEGER NOT NULL,
     done_at INTEGER
   )`,
  // Long private links that were closed before they ran out (E3).
  `CREATE TABLE IF NOT EXISTS revoked (sig TEXT PRIMARY KEY, at INTEGER NOT NULL)`,
  // Comments and reactions per share page (E4).
  `CREATE TABLE IF NOT EXISTS pages (
     page TEXT PRIMARY KEY,
     comments INTEGER NOT NULL DEFAULT 0,
     reactions INTEGER NOT NULL DEFAULT 0
   )`,
  `CREATE TABLE IF NOT EXISTS comments (
     id INTEGER PRIMARY KEY AUTOINCREMENT,
     page TEXT NOT NULL,
     name TEXT NOT NULL,
     body TEXT NOT NULL,
     at INTEGER NOT NULL
   )`,
  `CREATE INDEX IF NOT EXISTS comments_page ON comments (page, id)`,
  `CREATE TABLE IF NOT EXISTS reactions (
     page TEXT NOT NULL,
     emoji TEXT NOT NULL,
     count INTEGER NOT NULL DEFAULT 0,
     PRIMARY KEY (page, emoji)
   )`,
  // Rate limits and one reaction per visitor: a salted hash of the address
  // that changes every day, never the address itself; rows older than two
  // days are deleted as new ones come in.
  `CREATE TABLE IF NOT EXISTS visitors (
     hash TEXT NOT NULL,
     action TEXT NOT NULL,
     at INTEGER NOT NULL
   )`,
  `CREATE INDEX IF NOT EXISTS visitors_hash ON visitors (hash, action, at)`,
  // Where objects are read from, in order (O4). kind r2 is the R2 binding.
  `CREATE TABLE IF NOT EXISTS origins (
     id TEXT PRIMARY KEY,
     position INTEGER NOT NULL,
     kind TEXT NOT NULL,
     endpoint TEXT,
     bucket TEXT,
     region TEXT,
     path_style INTEGER NOT NULL DEFAULT 0,
     access_key_id TEXT,
     secret_sealed TEXT
   )`,
  // Old links kept working after a move from another service (N4). host ''
  // matches every host.
  `CREATE TABLE IF NOT EXISTS redirects (
     host TEXT NOT NULL,
     path TEXT NOT NULL,
     target TEXT NOT NULL,
     source TEXT,
     created_at INTEGER NOT NULL,
     PRIMARY KEY (host, path)
   )`
];
var MIGRATIONS = { 1: V1 };
var ready = null;
function ensureSchema(env) {
  if (!ready) {
    ready = migrate(env).catch((error2) => {
      ready = null;
      throw error2;
    });
  }
  return ready;
}
async function migrate(env) {
  const db = env.DB;
  let current = 0;
  try {
    const [meta, origins] = await db.batch([db.prepare(`SELECT k, v FROM meta`), db.prepare(`SELECT * FROM origins ORDER BY position`)]);
    const rows = meta.results ?? [];
    current = Number(rows.find((row) => row.k === "schema")?.v) || 0;
    if (current >= SCHEMA) {
      primeConfig(rows);
      primeOrigins(origins.results ?? []);
    }
  } catch {
    current = 0;
  }
  if (current >= SCHEMA) return;
  for (let version = current + 1; version <= SCHEMA; version++) {
    const steps = MIGRATIONS[version] ?? [];
    await db.batch([
      ...steps.map((sql) => db.prepare(sql)),
      db.prepare(`INSERT INTO meta (k, v) VALUES ('schema', ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v`).bind(String(version))
    ]);
  }
}

// src/admin.ts
async function authorized(env, request) {
  const header = request.headers.get("authorization") ?? "";
  const match = /^Bearer (\S+)$/.exec(header);
  if (!match || !env.EDGE_KEY) return false;
  return sameSecret(match[1], env.EDGE_KEY);
}
async function admin(env, request, url, route) {
  if (!await authorized(env, request)) return error(401, "Wrong or missing edge key.");
  const method = request.method;
  if (route === "status" && method === "GET") {
    const counts = await env.DB.batch([
      env.DB.prepare(`SELECT COUNT(*) AS n FROM stats`),
      env.DB.prepare(`SELECT COALESCE(MAX(id), 0) AS n FROM events`),
      env.DB.prepare(`SELECT COUNT(*) AS n FROM limits WHERE used < max`),
      env.DB.prepare(`SELECT COUNT(*) AS n FROM comments`),
      env.DB.prepare(`SELECT COUNT(*) AS n FROM redirects`)
    ]);
    const n = (i) => counts[i].results?.[0]?.n ?? 0;
    return json({
      app: APP,
      version: VERSION,
      schema: SCHEMA,
      features: FEATURES,
      r2: !!env.BUCKET,
      config: await readConfig(env),
      counts: { keys: n(0), lastEvent: n(1), openLimits: n(2), comments: n(3), redirects: n(4) }
    });
  }
  if (route === "config" && method === "PUT") {
    const input = await readJSON(request);
    if (!input) return error(400, "Bad JSON.");
    const problem = await writeConfig(env, input);
    if (problem) return error(400, problem);
    clearConfigCache();
    return json(await readConfig(env));
  }
  if (route === "stats" && method === "POST") {
    const input = await readJSON(request);
    const keys = Array.isArray(input?.keys) ? input.keys.filter((k) => typeof k === "string").slice(0, 500) : null;
    if (!keys) return error(400, "keys must be a list of up to 500 object keys.");
    return json({ stats: await statsFor(env, keys) });
  }
  if (route === "stats/import" && method === "POST") {
    const input = await readJSON(request, 5e6);
    if (!input || !Array.isArray(input.items) || input.items.length > 5e3) return error(400, "items must be a list of up to 5000 entries.");
    return json({ imported: await importStats(env, input.items) });
  }
  if (route === "events" && method === "GET") {
    const since = Math.max(0, Number(url.searchParams.get("since") ?? "0") || 0);
    const limit = Math.min(500, Math.max(1, Number(url.searchParams.get("limit") ?? "100") || 100));
    const events = await eventsSince(env, since, limit);
    return json({ events, last: events.length > 0 ? events[events.length - 1].id : since });
  }
  if (route === "forget" && method === "POST") {
    const input = await readJSON(request);
    const raw = Array.isArray(input?.keys) ? input.keys : null;
    if (!raw || raw.length > 100 || !raw.every((k) => typeof k === "string" && k.length > 0)) {
      return error(400, "keys must be a list of up to 100 object keys.");
    }
    const keys = [...new Set(raw)];
    if (keys.length > 0) {
      const list = keys.map(() => "?").join(", ");
      const remove = (table, column) => env.DB.prepare(`DELETE FROM ${table} WHERE ${column} IN (${list})`).bind(...keys);
      await env.DB.batch([
        remove("stats", "key"),
        remove("events", "key"),
        remove("limits", "key"),
        remove("pages", "page"),
        remove("comments", "page"),
        remove("reactions", "page")
      ]);
      await dropFromCache(url, keys);
    }
    return json({ ok: true });
  }
  if (route === "limits") {
    if (method === "PUT") {
      const input = await readJSON(request);
      if (!input) return error(400, "Bad JSON.");
      const problem = validateLimit(input);
      if (problem) return error(400, problem);
      return json(describeLimit(await putLimit(env, input.key, input.max, input.deleteFile !== false)));
    }
    const key = url.searchParams.get("key") ?? "";
    if (method === "GET") {
      const row = await getLimit(env, key);
      return row ? json(describeLimit(row)) : error(404, "No limit for this key.");
    }
    if (method === "DELETE") {
      await deleteLimit(env, key);
      return json({ ok: true });
    }
  }
  if (route === "links" && method === "POST") {
    const input = await readJSON(request);
    if (!input || typeof input.key !== "string" || input.key.length === 0) return error(400, "key is required.");
    if (typeof input.expires !== "number" || !Number.isInteger(input.expires) || input.expires <= now()) return error(400, "expires must be a future Unix time in seconds.");
    const token = await signLink(env.EDGE_KEY, { k: input.key, x: input.expires });
    const name = typeof input.name === "string" && input.name ? input.name : input.key.split("/").pop();
    return json({ token, url: `${url.origin}/_aktar/s/${token}/${encodeURIComponent(name)}` });
  }
  if (route === "links/revoke" && method === "POST") {
    const input = await readJSON(request);
    if (!input || typeof input.token !== "string") return error(400, "token is required.");
    const check = await verifyLink(env.EDGE_KEY, input.token, 0);
    if (!check.ok && check.reason !== "expired") return error(400, "Not a link this Worker signed.");
    const sig = input.token.slice(input.token.indexOf(".") + 1);
    await env.DB.prepare(`INSERT INTO revoked (sig, at) VALUES (?, ?) ON CONFLICT (sig) DO NOTHING`).bind(sig, now()).run();
    return json({ ok: true });
  }
  if (route === "pages") {
    if (method === "PUT") {
      const input = await readJSON(request);
      if (!input || typeof input.page !== "string" || !input.page.endsWith(".html")) return error(400, "page must be a share page key (.html).");
      await setPage(env, input.page, input.comments === true, input.reactions === true);
      return json({ page: input.page, comments: input.comments === true, reactions: input.reactions === true });
    }
    if (method === "GET") {
      const page = url.searchParams.get("page") ?? "";
      const settings = await pageSettings(env, page);
      return json({
        page,
        comments: settings?.comments === 1,
        reactions: settings?.reactions === 1,
        // Counts stay readable after the page's comments and reactions are
        // turned off (the settings row is gone then, the counts aren't).
        reactionCounts: await reactionCounts(env, page)
      });
    }
  }
  if (route === "comments") {
    if (method === "GET") {
      const page = url.searchParams.get("page");
      if (page) return json({ comments: await listComments(env, page, 500) });
      const { results } = await env.DB.prepare(`SELECT id, page, name, body, at FROM comments ORDER BY id DESC LIMIT 200`).all();
      return json({ comments: results ?? [] });
    }
    if (method === "DELETE") {
      const id = Number(url.searchParams.get("id"));
      if (!Number.isInteger(id)) return error(400, "id is required.");
      await env.DB.prepare(`DELETE FROM comments WHERE id = ?`).bind(id).run();
      return json({ ok: true });
    }
  }
  if (route === "origins") {
    if (method === "GET") return json({ origins: (await listOrigins(env)).map(describe), r2: !!env.BUCKET });
    if (method === "PUT") {
      const input = await readJSON(request);
      const problem = validateOrigins(input?.origins);
      if (problem) return error(400, problem);
      const failure = await replaceOrigins(env, input.origins);
      if (failure) return error(400, failure);
      return json({ origins: (await listOrigins(env)).map(describe), r2: !!env.BUCKET });
    }
    if (method === "DELETE") {
      await env.DB.prepare(`DELETE FROM origins`).run();
      clearOriginCache();
      return json({ origins: [], r2: !!env.BUCKET });
    }
  }
  if (route === "redirects") {
    if (method === "GET") {
      const host = url.searchParams.get("host");
      const limit = Math.min(1e3, Math.max(1, Number(url.searchParams.get("limit") ?? "200") || 200));
      const after = url.searchParams.get("after") ?? "";
      const statement = host !== null ? env.DB.prepare(`SELECT host, path, target, source, created_at FROM redirects WHERE host = ? AND path > ? ORDER BY path LIMIT ?`).bind(host, after, limit) : env.DB.prepare(`SELECT host, path, target, source, created_at FROM redirects WHERE path > ? ORDER BY path LIMIT ?`).bind(after, limit);
      const { results } = await statement.all();
      return json({ redirects: results ?? [] });
    }
    if (method === "PUT") {
      const input = await readJSON(request, 5e6);
      if (!input || !Array.isArray(input.items) || input.items.length > 5e3) return error(400, "items must be a list of up to 5000 entries.");
      const statements = [];
      for (const item of input.items) {
        const path = typeof item.path === "string" ? normalizePath(item.path) : null;
        const host = typeof item.host === "string" ? item.host.toLowerCase() : "";
        if (!path || typeof item.target !== "string" || !validTarget(item.target) || !/^[a-z0-9.-]*$/.test(host)) return error(400, `Bad redirect: ${JSON.stringify(item).slice(0, 200)}`);
        statements.push(
          env.DB.prepare(
            `INSERT INTO redirects (host, path, target, source, created_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (host, path) DO UPDATE SET target = excluded.target, source = excluded.source`
          ).bind(host, path, item.target, typeof item.source === "string" ? item.source.slice(0, 40) : null, now())
        );
      }
      for (let i = 0; i < statements.length; i += 100) await env.DB.batch(statements.slice(i, i + 100));
      return json({ saved: statements.length });
    }
    if (method === "DELETE") {
      const source = url.searchParams.get("source");
      if (source) {
        await env.DB.prepare(`DELETE FROM redirects WHERE source = ?`).bind(source).run();
        return json({ ok: true });
      }
      const host = (url.searchParams.get("host") ?? "").toLowerCase();
      const path = normalizePath(url.searchParams.get("path") ?? "");
      if (!path) return error(400, "path or source is required.");
      await env.DB.prepare(`DELETE FROM redirects WHERE host = ? AND path = ?`).bind(host, path).run();
      return json({ ok: true });
    }
  }
  return error(404, "No such admin endpoint.");
}

// src/index.ts
var index_default = {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    try {
      return await handle(request, env, ctx, url);
    } catch (cause) {
      console.error("aktar-edge", cause);
      return error(500, "Aktar Edge failed to answer.");
    }
  }
};
function country(request) {
  return request.cf?.country ?? null;
}
async function handle(request, env, ctx, url) {
  const path = url.pathname;
  if (path === `/${RESERVED}v1/info`) {
    return json({ app: APP, version: VERSION, schema: SCHEMA, features: FEATURES }, 200, { "access-control-allow-origin": "*" });
  }
  if (path.startsWith(`/${RESERVED}`)) {
    const rest = path.slice(RESERVED.length + 1);
    if (rest.startsWith("s/") && (request.method === "GET" || request.method === "HEAD")) return signedLink(request, env, ctx, url, rest.slice(2));
    await ensureSchema(env);
    if (rest.startsWith("v1/admin/")) return admin(env, request, url, rest.slice("v1/admin/".length).replace(/\/$/, ""));
    if (rest === "v1/feedback" && request.method === "GET") return getFeedback(env, url);
    if (rest === "v1/feedback/comment" && request.method === "POST") return postComment(env, request, url, ctx);
    if (rest === "v1/feedback/reaction" && request.method === "POST") return postReaction(env, request, url);
    if (rest === "v1/feedback.js" && request.method === "GET") return widgetScript();
    return notFound();
  }
  if (request.method !== "GET" && request.method !== "HEAD") {
    return new Response("Method not allowed", { status: 405, headers: { allow: "GET, HEAD" } });
  }
  const key = keyFromPath(path);
  if (!key || isNestedLimitedKey(key)) return notFound();
  if (isLimitedKey(key)) return limited(request, env, ctx, key);
  const ready2 = ensureSchema(env);
  const counted = (status) => {
    const hit = classify(key, request, isBot(request));
    if (hit && status < 300) ctx.waitUntil(ready2.then(() => count(env, key, hit, country(request))).catch(() => {
    }));
  };
  const cached = request.method === "GET" ? cacheURL(url, key) : null;
  if (cached) {
    ready2.catch(() => {
    });
    const hit = await fromCache(cached, request);
    if (hit) {
      counted(hit.status);
      return hit;
    }
  }
  const readAt = Date.now();
  const feedback = key.endsWith(".html") && request.method === "GET" ? ready2.then(() => Promise.all([pageSettings(env, key), readConfig(env)])).catch(() => "failed") : null;
  const fetched = await fetchObject(env, key, request, request.method, { ready: ready2, lastKnown: ctx });
  if (!fetched) {
    const target = await findRedirect(env, url.hostname, path);
    if (target) return Response.redirect(target.startsWith("/") ? url.origin + target : target, 301);
    return notFound();
  }
  counted(fetched.status);
  let response = toResponse(fetched, request.method);
  const seconds = cached ? cacheSeconds(fetched.status, response.headers) : 0;
  if (cached && seconds > 0) ctx.waitUntil(intoCache(cached, response.clone(), seconds, readAt));
  if (feedback && fetched.status === 200 && (fetched.headers.get("content-type") ?? "").startsWith("text/html")) {
    const answer = await feedback;
    if (answer === "failed") {
      response.headers.set("cache-control", "no-store");
      return response;
    }
    const [settings, config] = answer;
    if (settings) {
      response = inject(response, key, settings, settings.comments === 1 && config.hasTurnstileSecret && !!config.turnstileSiteKey);
      response.headers.set("cache-control", "no-store");
      response.headers.delete("content-length");
      response.headers.delete("etag");
    }
  }
  return response;
}
function toResponse(fetched, method, extra = {}) {
  const headers = new Headers(fetched.headers);
  for (const [name, value] of Object.entries(extra)) headers.set(name, value);
  return new Response(method === "HEAD" || fetched.status === 304 ? null : fetched.body, { status: fetched.status, headers });
}
var PRIVATE_HEADERS = { "cache-control": "private, no-store", "x-robots-tag": "noindex, nofollow", "referrer-policy": "no-referrer" };
async function limited(request, env, ctx, key) {
  const ready2 = ensureSchema(env);
  const allowed = ready2.then(() => getLimit(env, key)).then((row) => !!row && row.used < row.max);
  const range = request.headers.get("range");
  const continuing = !!range && !/^bytes=0-/.test(range.trim());
  if (request.method === "HEAD" || continuing) {
    const fetched2 = await fetchObject(env, key, request, request.method, { ready: ready2, allowed });
    return fetched2 ? toResponse(fetched2, request.method, PRIVATE_HEADERS) : notFound();
  }
  if (isUnfurler(request)) {
    if (!await allowed) return notFound();
    return new Response("This link has a download limit, so it has no preview.", {
      status: 403,
      headers: { "content-type": "text/plain; charset=utf-8", ...PRIVATE_HEADERS }
    });
  }
  const fetched = await fetchObject(env, key, request, "GET", { ready: ready2, allowed });
  if (!fetched || fetched.status >= 300) {
    await fetched?.body?.cancel();
    return notFound();
  }
  const taken = await takeDownload(env, key);
  if (!taken) {
    await fetched.body?.cancel();
    return notFound();
  }
  ctx.waitUntil(count(env, key, "download", country(request)).catch(() => {
  }));
  const last = taken.used >= taken.max;
  if (!last || !fetched.body) {
    if (last) ctx.waitUntil(finish(env, key, taken.delete_file === 1, country(request)));
    return toResponse(fetched, "GET", PRIVATE_HEADERS);
  }
  const { readable, writable } = passThrough(fetched.headers);
  ctx.waitUntil(
    fetched.body.pipeTo(writable).catch(() => {
    }).then(() => finish(env, key, taken.delete_file === 1, country(request)))
  );
  return toResponse({ ...fetched, body: readable }, "GET", PRIVATE_HEADERS);
}
function passThrough(headers) {
  const length = headers.get("content-length");
  if (length === null || !/^\d+$/.test(length) || headers.has("content-encoding")) return new IdentityTransformStream();
  return new FixedLengthStream(Number(length));
}
async function finish(env, key, deleteFile, where) {
  try {
    if (deleteFile) await deleteObject(env, key);
    await addEvent(env, "limit_reached", key, where, deleteFile ? "deleted" : null);
  } catch (cause) {
    console.error("aktar-edge finish", cause);
  }
}
async function signedLink(request, env, ctx, url, rest) {
  const token = rest.split("/")[0];
  const check = await verifyLink(env.EDGE_KEY, token, Math.floor(Date.now() / 1e3));
  if (!check.ok) {
    return new Response(check.reason === "expired" ? "This link has expired." : "Not found", {
      status: check.reason === "expired" ? 410 : 404,
      headers: { "content-type": "text/plain; charset=utf-8", ...PRIVATE_HEADERS }
    });
  }
  const ready2 = ensureSchema(env);
  const revoked = ready2.then(() => env.DB.prepare(`SELECT 1 AS r FROM revoked WHERE sig = ?`).bind(check.sig).first());
  const closed = () => new Response("This link was closed by its owner.", { status: 410, headers: { "content-type": "text/plain; charset=utf-8", ...PRIVATE_HEADERS } });
  const key = check.payload.k;
  if (isLimitedKey(key) || isNestedLimitedKey(key)) return await revoked ? closed() : notFound();
  const fetched = await fetchObject(env, key, request, request.method, { ready: ready2, allowed: revoked.then((row) => !row) });
  if (await revoked) return closed();
  if (!fetched) return notFound();
  const hit = classify(key, request, isBot(request));
  if (hit && fetched.status < 300) ctx.waitUntil(count(env, key, hit, country(request)).catch(() => {
  }));
  const extra = { ...PRIVATE_HEADERS };
  if (url.searchParams.get("download") === "1") {
    const name = key.split("/").pop() || "download";
    extra["content-disposition"] = `attachment; filename*=UTF-8''${encodeURIComponent(name)}`;
  }
  return toResponse(fetched, request.method, extra);
}
export {
  index_default as default
};
