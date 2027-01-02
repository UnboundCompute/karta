"use strict";
// Everything that comes from a person or an agent is put in with textContent, never as HTML.

const $ = (id) => document.getElementById(id);
const EVERY = 1000;
// While an answer is being written, so that it grows in small steps.
const EVERY_LIVE = 150;
const EVERY_THINKING = 300;

let token = document.querySelector("meta[name=karta-token]").content;
let rev = "";
let state = { file: "", models: [], people: [], reports: [] };
let chosen = null; // the ID of the person whose chat is open
let messages = []; // of that chat, as far as loaded
let more = false; // are there older ones
let loaded = false; // has the first part of that chat arrived
let online = true;
let sending = false;
let added = null; // a person to open as soon as the list has them

// What this tab remembers, also when the page is loaded again.
const kept = {
  get(name, other) {
    try { return JSON.parse(sessionStorage.getItem(name)) ?? other; } catch { return other; }
  },
  set(name, value) {
    try { sessionStorage.setItem(name, JSON.stringify(value)); } catch { /* full or not allowed */ }
  },
};
// Messages that karta has not confirmed yet. Each keeps its ID, so that sending one again
// after a lost answer gives one message.
// `sent` ones are confirmed, and only stay on the page until they come back as saved messages.
let outbox = kept.get("outbox", []).filter((m) => !m.sent);
const drafts = kept.get("drafts", {});
let lastReport = kept.get("lastReport", 0);

class Refused extends Error {
  constructor(status, why) { super(why); this.status = status; }
}

async function call(path, body, again = true) {
  const options = { headers: { "X-Karta-Token": token }, signal: AbortSignal.timeout(body?.files ? 60000 : 8000) };
  if (body) {
    options.method = "POST";
    options.headers["Content-Type"] = "application/json";
    options.body = JSON.stringify(body);
  }
  const answer = await fetch(path, options);
  if (answer.status === 403 && again) {
    // karta was started again and has a new token, which stands in its page.
    const page = await (await fetch("/", { signal: AbortSignal.timeout(8000) })).text();
    const found = page.match(/name="karta-token" content="([0-9a-f]+)"/);
    if (found) token = found[1];
    return call(path, body, false);
  }
  const data = await answer.json();
  if (!answer.ok) throw new Refused(answer.status, data.error);
  return data;
}

function element(tag, kind, text) {
  const e = document.createElement(tag);
  if (kind) e.className = kind;
  if (text !== undefined) e.textContent = text;
  return e;
}

const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const date = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const longDate = new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long", year: "numeric" });
const dayOf = (at) => new Date(at).toDateString();

function dayName(at) {
  const yesterday = new Date();
  yesterday.setDate(yesterday.getDate() - 1);
  if (dayOf(at) === dayOf(Date.now())) return "Today";
  if (dayOf(at) === yesterday.toDateString()) return "Yesterday";
  return longDate.format(at);
}

function time(at, short) {
  const t = element("time", "", short && dayOf(at) !== dayOf(Date.now()) ? date.format(at) : clock.format(at));
  t.dateTime = new Date(at).toISOString();
  return t;
}

const person = () => state.people.find((p) => p.id === chosen);

// The list keeps its buttons, so that the keyboard focus stays where it is.
function drawPeople() {
  const list = $("people");
  const old = new Map([...list.children].map((li) => [Number(li.dataset.id), li]));
  for (const p of state.people) {
    let li = old.get(p.id);
    if (!li) {
      li = element("li");
      li.dataset.id = p.id;
      const button = element("button");
      button.type = "button";
      button.addEventListener("click", () => choose(p.id, true));
      li.append(button);
      list.append(li);
    }
    old.delete(p.id);
    const button = li.firstChild;
    button.setAttribute("aria-current", String(p.id === chosen));
    const last = p.last ? (p.last.mine ? "You: " : "") + wordsOf(p.last) : p.member ? "No messages yet" : "";
    const parts = [element("span", "name", p.member ? p.name : `${p.name} (read only)`)];
    parts.push(p.last ? time(p.last.at, true) : element("span"));
    parts.push(element("span", p.thinking ? "last busy" : "last", p.thinking ? "Thinking..." : last));
    if (p.unread > 0) {
      const count = element("span", "count", p.unread);
      count.append(element("span", "hidden", " unread"));
      parts.push(count);
    }
    button.replaceChildren(...parts);
  }
  for (const li of old.values()) li.remove();
}

function drawReports() {
  const newest = Math.max(0, ...state.reports.filter((r) => !r.note).map((r) => r.at));
  if (!$("reports").hidden && newest > lastReport) {
    lastReport = newest;
    kept.set("lastReport", newest);
  }
  const fresh = state.reports.filter((r) => !r.note && r.at > lastReport).length;
  const count = $("report-count");
  count.hidden = fresh === 0;
  count.replaceChildren(String(fresh), element("span", "hidden", " new"));
  $("no-reports").hidden = state.reports.length > 0;
  $("report-list").replaceChildren(...state.reports.map((r) => {
    const li = element("li", r.note ? "note" : "");
    const head = element("p", "head");
    head.append(element("span", "kind", r.note ? "Note" : "Report"), " ", time(r.at), r.agent ? ` ${r.agent}` : "");
    if (dayOf(r.at) !== dayOf(Date.now())) head.append(`, ${date.format(r.at)}`);
    li.append(head, element("p", "what", r.text));
    return li;
  }));
}

function drawHead() {
  const p = person();
  document.title = state.file ? `${state.file} - karta` : "karta";
  $("file").textContent = state.file || "karta";
  const models = state.models.map((m) => m.model);
  $("model").textContent = models.length ? `Model: ${models.join(", ")}` : "No AI model";
  $("model").title = $("model").textContent;
  $("nobody").hidden = Boolean(p);
  $("talk").hidden = !p;
  if (!p) return;
  $("who").textContent = p.name;
  $("role").textContent = p.member ? `You write as ${p.name}` : "Read only";
  $("write").hidden = !p.member;
  $("read-only").hidden = p.member;
  const thinking = p.thinking ? "Thinking..." : "";
  // Set only when it changes, or a screen reader says it every second.
  if ($("thinking").textContent !== thinking) $("thinking").textContent = thinking;
}

const scroller = $("scroll");
const atEnd = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 60;

function toEnd() {
  scroller.scrollTop = scroller.scrollHeight;
  $("newest").hidden = true;
}

// Bubbles by key. Only what is new is added, so that a screen reader reads only that.
const shown = new Map();

function bubble(key, m, note) {
  let li = shown.get(key);
  if (!li) {
    li = element("li", "message");
    li.append(element("span", "hidden"), element("span", "meta"));
    li.children[0].after(...quoteOf(m), ...(m.text.trim() ? [element("span", "text", m.text)] : []), ...filesIn(m));
    shown.set(key, li);
  }
  li.className = `message${m.mine ? " mine" : ""}${m.failed ? " failed" : ""}`;
  li.children[0].textContent = m.mine ? "You: " : "Agent: ";
  const meta = note ?? clock.format(m.at);
  const place = li.querySelector(".meta");
  if (place.textContent !== meta) place.textContent = meta;
  drawButtons(li, m);
  return li;
}

function drawMessages() {
  const list = $("messages");
  const want = [];
  const keys = new Set();
  let day = "";
  const separate = (at) => {
    if (dayOf(at) === day) return;
    day = dayOf(at);
    const key = `day ${day}`;
    keys.add(key);
    if (!shown.has(key)) shown.set(key, element("li", "day"));
    const name = dayName(at);
    if (shown.get(key).textContent !== name) shown.get(key).textContent = name;
    want.push(shown.get(key));
  };
  for (const m of messages) {
    separate(m.at);
    const key = m.client ?? `m${m.seq}`;
    keys.add(key);
    want.push(bubble(key, m));
  }
  for (const m of outbox.filter((m) => m.person === chosen && !keys.has(m.client))) {
    separate(m.at);
    keys.add(m.client);
    want.push(bubble(m.client, { ...m, mine: true }, m.sent ? undefined : online ? "Sending..." : "Not sent yet, trying again"));
  }
  for (const [key, li] of shown) {
    if (!keys.has(key)) { li.remove(); shown.delete(key); }
  }
  let place = list.firstChild;
  for (const li of want) {
    if (li === place) place = place.nextSibling;
    else list.insertBefore(li, place);
  }
  $("older").hidden = !more;
}

// What the agent is writing. A screen reader gets only the whole message.
function drawLive(text) {
  const stay = atEnd();
  if ($("live").textContent !== text) $("live").textContent = text;
  $("live").hidden = !text;
  if (stay) toEnd();
}

// Takes messages that have arrived out of the outbox.
function arrived(found) {
  const clients = new Set(found.map((m) => m.client));
  outbox = outbox.filter((m) => !clients.has(m.client));
  kept.set("outbox", outbox);
}

function addMessages(found) {
  const last = messages.length ? messages[messages.length - 1].seq : 0;
  const fresh = found.filter((m) => m.seq > last);
  messages.push(...fresh);
  return fresh;
}

// Tells karta what was read, but only while somebody can really see it.
async function markSeen() {
  const p = person();
  const last = messages[messages.length - 1];
  if (!p || !p.unread || !last || document.hidden || !document.hasFocus() || !atEnd()) return;
  if (matchMedia("(max-width: 700px)").matches && !document.body.classList.contains("talking")) return;
  try { await call("/api/seen", { person: p.id, upto: last.seq }); } catch { /* asked again soon */ }
}

async function choose(id, byHand) {
  if (chosen !== null) saveDraft();
  if (id !== chosen || !loaded) {
    chosen = id;
    messages = [];
    more = false;
    loaded = false;
    shown.clear();
    clearFlows();
    $("messages").replaceChildren();
    $("messages").setAttribute("aria-live", "off");
    $("text").value = drafts[id] ?? "";
    $("write-error").textContent = "";
    $("join-error").textContent = "";
    drawPicked();
  }
  kept.set("chosen", id);
  if (byHand) document.body.classList.add("talking");
  drawPeople();
  drawHead();
  grow();
  if (byHand) (person()?.member ? $("text") : $("who")).focus();
  await load();
}

async function load() {
  const id = chosen;
  if (id === null || loaded) return;
  try {
    const page = await call(`/api/messages?person=${id}`);
    if (id !== chosen || loaded) return;
    messages = page.messages;
    more = page.more;
    loaded = true;
    arrived(messages);
    outbox = outbox.filter((m) => !m.sent);
    drawMessages();
    toEnd();
    // From here on, new messages are read out.
    setTimeout(() => $("messages").setAttribute("aria-live", "polite"), 200);
    markSeen();
  } catch { /* the next round tries again */ }
}

async function older() {
  const id = chosen;
  const first = messages[0];
  if (!first) return;
  $("messages").setAttribute("aria-live", "off");
  try {
    const page = await call(`/api/messages?person=${id}&before=${first.seq}`);
    if (id !== chosen || messages[0] !== first) return;
    const height = scroller.scrollHeight - scroller.scrollTop;
    messages.unshift(...page.messages);
    more = page.more;
    drawMessages();
    scroller.scrollTop = scroller.scrollHeight - height;
  } catch { /* the button is still there */ }
  setTimeout(() => $("messages").setAttribute("aria-live", "polite"), 200);
}

function setOnline(now) {
  if (now === online) return;
  online = now;
  $("lost").hidden = now;
  drawMessages();
}

// One round after the other, never two at once. Gives true if there is more to get now.
async function round() {
  const id = chosen;
  let path = `/api/state?rev=${rev}`;
  if (loaded) path += `&person=${id}&after=${messages.length ? messages[messages.length - 1].seq : 0}`;
  const answer = await call(path);
  setOnline(true);
  rev = answer.rev;
  if (answer.people) {
    state = answer;
    if (chosen !== null && !person()) {
      // Another database file. Nothing that was loaded belongs to it.
      chosen = null;
      loaded = false;
      document.body.classList.remove("talking");
    }
    drawPeople();
    drawReports();
    drawHead();
    if (state.people.some((p) => p.id === added)) {
      const id = added;
      added = null;
      await choose(id, true);
    }
    if (chosen === null && state.people.length) {
      const before = kept.get("chosen", null);
      const first = state.people.find((p) => p.id === before) ?? state.people[0];
      await choose(first.id, false);
    }
  }
  if (answer.new && id === chosen && loaded) {
    const stay = atEnd();
    const fresh = addMessages(answer.new.messages);
    if (fresh.length) {
      arrived(fresh);
      drawMessages();
      if (stay) toEnd();
      else if (fresh.some((m) => !m.mine)) $("newest").hidden = false;
    }
    // A message that has just arrived may be the whole of what was shown.
    drawLive(fresh.some((m) => !m.mine) ? "" : answer.live ?? "");
    drawFlows(answer.flows ?? [], answer.asks ?? [], answer.lists ?? []);
  } else if (id !== chosen) {
    drawLive("");
  }
  if (!loaded) await load();
  await markSeen();
  return Boolean(answer.new?.more);
}

let timer = 0;
let busy = false;
let wanted = false;

async function poll() {
  clearTimeout(timer);
  if (busy) { wanted = true; return; }
  busy = true;
  wanted = false;
  let soon = false;
  try {
    soon = await round();
  } catch {
    // Also when karta answers with an error: what is shown may be old, and that must be seen.
    setOnline(false);
  }
  busy = false;
  flush();
  const pause = !$("live").hidden ? EVERY_LIVE : person()?.thinking ? EVERY_THINKING : EVERY;
  timer = setTimeout(poll, soon || wanted ? 0 : pause);
}

// Sends what waits, in the order it was typed.
async function flush() {
  if (sending) return;
  sending = true;
  try {
    for (let m; (m = outbox.find((o) => !o.sent)); ) {
      try {
        await call("/api/send", { person: m.person, client: m.client, text: m.text, about: m.about, files: filesOf(m) });
        packed.delete(m.client);
      } catch (e) {
        if (!(e instanceof Refused) || e.status >= 500 || e.status === 403 || e.status === 408) break;
        // karta will never take it. The words go back into the box and are not lost.
        const now = m.person === chosen ? $("text").value : drafts[m.person] ?? "";
        unpack(m);
        drafts[m.person] = now && m.text ? `${m.text}\n${now}` : m.text || now;
        kept.set("drafts", drafts);
        if (m.person === chosen) {
          $("text").value = drafts[m.person];
          $("write-error").textContent = `Not sent: ${e.message}`;
          grow();
        }
        outbox = outbox.filter((o) => o !== m);
        kept.set("outbox", outbox);
        drawMessages();
        continue;
      }
      if (m.person === chosen) m.sent = true;
      else outbox = outbox.filter((o) => o !== m);
      kept.set("outbox", outbox);
      poll();
    }
  } finally {
    sending = false;
  }
}

function saveDraft() {
  drafts[chosen] = $("text").value;
  kept.set("drafts", drafts);
}

function grow() {
  const box = $("text");
  box.style.height = "auto";
  box.style.height = `${Math.min(box.scrollHeight + 2, 180)}px`;
}

// Puts words in the outbox, with the message that they quote.
function post(text, about, withFiles) {
  const quote = about && wordsOf(about).slice(0, 120);
  const client = crypto.randomUUID();
  outbox.push({ person: chosen, client, text, files: withFiles ? pack(client) : undefined, about: about?.seq, quote, at: Date.now() });
  kept.set("outbox", outbox);
  drawMessages();
  toEnd();
  flush();
}

$("write").addEventListener("submit", (e) => {
  e.preventDefault();
  const text = $("text").value;
  if ((!text.trim() && !pickedNow().length) || chosen === null) return;
  post(text, messages.find((m) => m.seq === quoting), true);
  stopQuote();
  $("text").value = "";
  $("write-error").textContent = "";
  saveDraft();
  grow();
});

$("text").addEventListener("keydown", (e) => {
  // While a character is being composed, Enter belongs to the input method.
  if (e.key !== "Enter" || e.shiftKey || e.isComposing || e.keyCode === 229) return;
  e.preventDefault();
  $("write").requestSubmit();
});
$("text").addEventListener("input", () => { saveDraft(); grow(); });

async function addPerson(name, error) {
  error.textContent = "";
  try {
    const { id } = await call("/api/people", { name });
    added = id;
    rev = "";
    poll();
    return true;
  } catch (e) {
    error.textContent = e instanceof Refused ? e.message : "No connection to karta. Try again in a moment.";
    return false;
  }
}

$("add").addEventListener("submit", async (e) => {
  e.preventDefault();
  if (await addPerson($("name").value, $("add-error"))) $("name").value = "";
});
$("join").addEventListener("click", () => addPerson(person().name, $("join-error")));

function toggleReports(open) {
  $("reports").hidden = !open;
  $("show-reports").setAttribute("aria-expanded", String(open));
  drawReports();
  (open ? $("hide-reports") : $("show-reports")).focus();
}
$("show-reports").addEventListener("click", () => toggleReports($("reports").hidden));
$("hide-reports").addEventListener("click", () => toggleReports(false));
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && !$("reports").hidden) toggleReports(false);
});

$("back").addEventListener("click", () => {
  document.body.classList.remove("talking");
  document.querySelector("#people button[aria-current=true]")?.focus();
});
$("older").addEventListener("click", older);
$("newest").addEventListener("click", () => { toEnd(); markSeen(); });
scroller.addEventListener("scroll", () => { if (atEnd()) $("newest").hidden = true; });
document.addEventListener("visibilitychange", () => { if (!document.hidden) poll(); });

poll();
