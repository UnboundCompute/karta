"use strict";
// The open flows of the chosen person, the buttons under a yes or no question, and quoting.
// Loaded before app.js, whose helpers it uses once the page runs.

let quoting = null; // the message that the next one quotes
let asks = []; // numbers of the messages that a button can answer
let lists = []; // of the questions about a list, which parts are answered
let drawn = ""; // what the list of flows shows now
const pressed = new Set(); // answered with a button, until karta has taken it

function stopQuote() {
  quoting = null;
  $("quote").hidden = true;
}

function startQuote(m) {
  quoting = m.seq;
  $("quoted").textContent = wordsOf(m).slice(0, 120);
  $("quote").hidden = false;
  $("text").focus();
}

function answerWith(m, word) {
  pressed.add(m.seq);
  post(word, m);
}

// The quote above the words of a message.
function quoteOf(m) {
  return m.quote ? [element("span", "quoted", m.quote)] : [];
}

function press(text, name, act) {
  const b = element("button", "", text);
  b.type = "button";
  b.setAttribute("aria-label", name);
  b.addEventListener("click", act);
  return b;
}

// Under a question about a list: which parts are answered. Gone once the whole question is.
function drawParts(li, m) {
  const list = lists.find((l) => l.seq === m.seq);
  const old = li.querySelector(".parts");
  if (!list) return old?.remove();
  const done = list.done.join(", ") || "none";
  const text = `Answered: ${done}. Still open: ${list.open.join(", ")}.`;
  if (old?.textContent === text) return;
  if (old) old.textContent = text;
  else li.querySelector(".meta").before(element("span", "parts", text));
}

// The buttons of a message. They stay as they are when nothing has changed, for the focus.
function drawButtons(li, m) {
  const member = Boolean(person()?.member);
  const open = member && asks.includes(m.seq) && !pressed.has(m.seq);
  const kind = m.seq && member ? (open ? "ask" : "quote") : "";
  drawParts(li, m);
  if (li.dataset.buttons === kind) return;
  li.dataset.buttons = kind;
  li.querySelector(".buttons")?.remove();
  if (!kind) return;
  const row = element("span", "buttons");
  const short = wordsOf(m).slice(0, 60);
  if (open) {
    row.append(press("Yes", `Yes to: ${short}`, () => answerWith(m, "yes")));
    row.append(press("No", `No to: ${short}`, () => answerWith(m, "no")));
  }
  row.append(press("Quote", `Quote: ${short}`, () => startQuote(m)));
  li.append(row);
}

async function changeFlow(flow, change) {
  if (change === "cancel" && !confirm(`Cancel ${flow.name}? What it has done is taken back.`)) return;
  const id = chosen;
  let why = "";
  try {
    await call("/api/flow", { person: id, flow: flow.id, change });
  } catch (e) {
    why = e instanceof Refused ? e.message : "No connection to karta. Try again in a moment.";
  }
  if (id === chosen) $("flow-error").textContent = why;
  poll();
}

function drawFlows(flows, open, parts) {
  for (const seq of pressed) if (!open.includes(seq)) pressed.delete(seq);
  if (JSON.stringify([open, parts]) !== JSON.stringify([asks, lists])) {
    asks = open;
    lists = parts;
    drawMessages();
  }
  const member = Boolean(person()?.member);
  const now = JSON.stringify([chosen, member, flows]);
  if (now === drawn) return;
  drawn = now;
  $("flows").hidden = flows.length === 0;
  $("flow-list").replaceChildren(...flows.map((f) => {
    const li = element("li");
    const where = f.state === "gone" ? `its step ${f.step} is not in the program any more`
      : f.step ? `at ${f.step}` : "at its start";
    const words = element("span", "title");
    words.append(element("strong", "", f.name), ` ${where}${f.state === "paused" ? ", paused" : ""}`);
    li.append(words);
    if (!member) return li;
    if (f.state === "open") li.append(press("Pause", `Pause ${f.name}`, () => changeFlow(f, "pause")));
    if (f.state === "paused") li.append(press("Resume", `Resume ${f.name}`, () => changeFlow(f, "resume")));
    li.append(press("Cancel", `Cancel ${f.name}`, () => changeFlow(f, "cancel")));
    return li;
  }));
}

function clearFlows() {
  stopQuote();
  asks = [];
  lists = [];
  drawn = "";
  $("flows").hidden = true;
  $("flow-list").replaceChildren();
  $("flow-error").textContent = "";
}

document.getElementById("stop-quote").addEventListener("click", () => { stopQuote(); $("text").focus(); });
