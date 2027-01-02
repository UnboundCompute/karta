"use strict";
// Pictures and files that go with a message. They wait in the memory of this tab only, as the
// place for what a tab remembers is too small for them. Loaded before app.js.

const MOST_FILES = 5;
const MOST_BYTES = 10e6;
const picked = new Map(); // by person: the files of the message being written
const packed = new Map(); // by the ID of a message that waits in the outbox

const pickedNow = () => picked.get(chosen) ?? [];

function drawPicked() {
  const files = pickedNow();
  $("picked").hidden = files.length === 0;
  $("picked").replaceChildren(...files.map((file) => {
    const li = element("li", "file", file.name);
    li.append(press("\u2715", `Do not send ${file.name}`, () => {
      picked.set(chosen, pickedNow().filter((f) => f !== file));
      drawPicked();
      $("text").focus();
    }));
    return li;
  }));
}

function read(file) {
  return new Promise((done, failed) => {
    const reader = new FileReader();
    reader.onload = () => done(reader.result);
    reader.onerror = () => failed(reader.error);
    reader.readAsDataURL(file);
  });
}

async function pick(list) {
  const id = chosen;
  const error = (why) => { if (id === chosen) $("write-error").textContent = why; };
  error("");
  for (const file of list) {
    const size = (picked.get(id) ?? []).reduce((n, f) => n + f.size, file.size);
    if (file.size === 0) { error(`${file.name} is empty`); continue; }
    if (size > MOST_BYTES) { error("The files of a message can have at most 10 MB together"); break; }
    let data;
    try { data = await read(file); } catch { error(`${file.name} cannot be read`); continue; }
    const now = picked.get(id) ?? [];
    if (now.length >= MOST_FILES) { error(`A message can have at most ${MOST_FILES} files`); break; }
    picked.set(id, [...now, { name: file.name, size: file.size, data }]);
    if (id === chosen) drawPicked();
  }
}

// Takes the files of the box for the message with this ID. Gives their names.
function pack(client) {
  const files = pickedNow();
  if (files.length) packed.set(client, files);
  picked.delete(chosen);
  drawPicked();
  return files.map((f) => f.name);
}

// What is sent of a message. Files are gone if the page was loaded again before they left.
function filesOf(m) {
  if (!m.files?.length) return undefined;
  const files = packed.get(m.client);
  if (!files) throw new Refused(400, "the page was loaded again, so its files must be chosen again");
  return files.map(({ name, data }) => ({ name, data }));
}

// A message that karta refused gives its files back to the box.
function unpack(m) {
  const files = packed.get(m.client);
  packed.delete(m.client);
  if (files) picked.set(m.person, [...files, ...(picked.get(m.person) ?? [])]);
  if (m.person === chosen) drawPicked();
}

// The names of the files under the words of a message.
function filesIn(m) {
  return (m.files ?? []).map((name) => element("span", "file", name));
}

// The words of a message, or its files if it has none.
const wordsOf = (m) => m.text.trim() ? m.text : (m.files ?? []).join(", ");

addEventListener("DOMContentLoaded", () => {
  $("attach").addEventListener("click", () => $("file-input").click());
  $("file-input").addEventListener("change", async () => {
    const files = [...$("file-input").files];
    // So that the same file can be chosen again.
    $("file-input").value = "";
    await pick(files);
    $("text").focus();
  });
  $("text").addEventListener("paste", (e) => {
    const files = [...(e.clipboardData?.files ?? [])];
    if (!files.length) return;
    e.preventDefault();
    pick(files);
  });
});
