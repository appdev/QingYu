// A save is kept until the server acknowledges it. Reloads can replay the same request ID.
let database;
let busy = false;
let shown;
let libraryRevision;
let labels = {};
let said = "";
let timer;

function db() {
  database ??= new Promise((resolve, reject) => {
    const request = indexedDB.open("quiet-selfhost", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("drafts");
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  return database;
}

async function run(mode, operation) {
  const storage = await db();
  return new Promise((resolve, reject) => {
    const tx = storage.transaction("drafts", mode);
    const request = operation(tx.objectStore("drafts"));
    tx.oncomplete = () => resolve(request.result);
    tx.onabort = () => reject(tx.error);
  });
}

export function drafts() { return run("readonly", store => store.getAll()); }
export function keep(id, body) { return run("readwrite", store => store.put(body, id)); }
export function forget(id) { return run("readwrite", store => store.delete(id)); }

export function setLibraryRevision(revision) {
  libraryRevision = revision;
  document.getElementById("server-update")?.replaceChildren();
}

export function showLibraryUpdate(revision) {
  const update = document.getElementById("server-update");
  if (!update || busy || document.hidden || !libraryRevision || revision === libraryRevision || update.firstChild) return;
  update.append(button(labels.reload, () => location.reload()));
}

export function setLabels(download, discard, confirm, reload, unreadable) { labels = { download, discard, confirm, reload, unreadable }; }

function button(text, click) {
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = text;
  b.addEventListener("click", click);
  return b;
}

export function guardExit(flush) {
  window.addEventListener("beforeunload", event => {
    flush();
    if (busy) { event.preventDefault(); event.returnValue = ""; }
  });
}

// Saving is mentioned only when it takes a while, and then so is its end. Trouble stays until it is over.
export function saveStatus(pending, state, message, recovery, dark) {
  busy = pending;
  document.getElementById("server-notices")?.classList.toggle("dark", dark);
  const key = JSON.stringify([state, message, recovery]);
  if (shown === key) return;
  shown = key;
  clearTimeout(timer);
  const status = document.getElementById("server-save");
  if (!status) return;
  const draw = () => { said = state; status.textContent = message; };
  const clear = () => { said = ""; status.replaceChildren(); };
  if (state === "saving") { if (said !== "saving") { if (said !== "saved") clear(); timer = setTimeout(draw, 1000); } return; }
  if (state === "saved") {
    if (said !== "saving" && said !== "error") return clear();
    draw();
    timer = setTimeout(clear, 1500);
    return;
  }
  draw();
  if (recovery) status.append(button(labels.download, () => download(status)), button(labels.discard, discard));
}

async function download(status) {
  try {
    const data = (await drafts()).map(body => JSON.parse(body));
    const url = URL.createObjectURL(new Blob([JSON.stringify(data)], { type: "application/json" }));
    const file = document.createElement("a");
    file.href = url;
    file.download = "qingyu-pending-saves.json";
    file.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  } catch (error) {
    status.textContent = labels.unreadable;
    console.error(error);
  }
}

async function discard() {
  if (!confirm(labels.confirm)) return;
  await run("readwrite", store => store.clear());
  location.reload();
}
