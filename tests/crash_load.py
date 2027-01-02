#!/usr/bin/env python3
"""Kills karta at random moments while several people write, and then compares what it saved
with what should be there: nothing lost, nothing done twice, nothing left of what was taken back.

Not part of the tests, as it takes about a minute. Needs only Python and a built karta:

    python3 tests/crash_load.py [--karta PATH] [--seconds 50] [--seed N]
"""
import argparse, collections, json, os, pathlib, random, re, shutil, signal, socket, sqlite3
import subprocess, sys, threading, time, urllib.request, uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
PEOPLE = ["Ann", "Bob", "Cleo", "Dan"]
PROGRAM = """
use chat { Message, send }
keep history 30.days
data Entry in db("CRASH_SHOP", table: "entries") { text: Text  state: Text }

agent Desk(person: Person) {
  starts and receives Message(m) if m.from == person
  data Note(text: Text, steps: Int) writer Desk
  data Gone(text: Text) writer Desk

  on Message(m) as taking(m.text) {
    let note = Note.add(text: m.text, steps: 1)
    let entry = Entry.add(text: m.text, state: "new")
    send(person, "got {m.text}")?
    try {
      Gone.add(m.text)
      Entry.add(text: m.text, state: "wrong")
      wait for 200.milliseconds
      fail "all of this is taken back"
    } except e { note.change(steps: note.steps + 1) }
    wait for 1.seconds
    entry.change(state: "done")
    note.change(steps: note.steps + 1)
    send(person, "done {m.text}")?
  }
}
"""


class Karta:
    """One karta after the other on the same database and port."""

    def __init__(self, program, folder):
        self.program, self.folder = program, folder
        self.env = {**os.environ, "CRASH_SHOP": "shop.sqlite"}
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        self.child = self.token = None

    def start(self):
        args = [self.program, "run", "desk.kr", "--web", "--port", str(self.port)]
        args += ["--people", ", ".join(PEOPLE)]
        with open(self.folder / "karta.log", "a") as log:
            self.child = subprocess.Popen(
                args, cwd=self.folder, env=self.env, stdout=log, stderr=log)
        for _ in range(200):
            if self.child.poll() is not None:
                sys.exit(f"karta ended by itself. See {self.folder}/karta.log")
            try:
                page = self.ask("/")
                self.token = re.search(r'karta-token" content="(\w+)"', page)[1]
                return
            except OSError:
                time.sleep(0.05)
        sys.exit("karta did not start")

    def kill(self):
        self.child.send_signal(signal.SIGKILL)
        self.child.wait()

    def ask(self, path, body=None):
        here = f"http://127.0.0.1:{self.port}"
        head = {"origin": here, "content-type": "application/json"}
        head["x-karta-token"] = self.token or ""
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(here + path, data, head)
        with urllib.request.urlopen(request, timeout=5) as reply:
            return reply.read().decode()


def write(karta, name, person, until, sent):
    """Like the page: tries again with the same ID until the message is taken."""
    dice = random.Random(name)
    n = 0
    while time.monotonic() < until:
        n += 1
        text = f"{name} {n}"
        body = {"person": person, "client": str(uuid.uuid4()), "text": text}
        sent.append(text)
        while True:
            try:
                karta.ask("/api/send", body)
                break
            except (OSError, ValueError):
                time.sleep(0.1)
        time.sleep(dice.uniform(0.2, 0.8))


def rows(path, sql):
    conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    try:
        return conn.execute(sql).fetchall()
    finally:
        conn.close()


def compare(folder, sent):
    """What is wrong, one line each."""
    wrong = []

    def same(what, found, wanted):
        found, wanted = collections.Counter(found), collections.Counter(wanted)
        for thing, n in (wanted - found).items():
            wrong.append(f"{what}: {n} x {thing!r} is missing")
        for thing, n in (found - wanted).items():
            wrong.append(f"{what}: {n} x {thing!r} is too much")

    chat = rows(folder / "desk.db-chat", "SELECT mine, text FROM karta_messages")
    same("Typed", [t for mine, t in chat if mine], sent)
    answers = [f"{word} {t}" for t in sent for word in ("got", "done")]
    same("Answers", [t for mine, t in chat if not mine], answers)
    same("Entry", rows(folder / "shop.sqlite", "SELECT text, state FROM entries"),
         [(t, "done") for t in sent])
    db = folder / "desk.db"
    same("Note", rows(db, 'SELECT text, steps FROM "Desk.Note"'), [(t, 3) for t in sent])
    same("Gone", rows(db, 'SELECT text FROM "Desk.Gone"'), [])
    same("Reports", rows(db, "SELECT text FROM karta_reports WHERE NOT log"), [])
    same("SQLite", rows(db, "PRAGMA integrity_check"), [("ok",)])
    return wrong


def main():
    args = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    args.add_argument("--karta", default=ROOT / "target/debug/karta")
    args.add_argument("--seconds", type=float, default=50)
    args.add_argument("--seed", type=int, default=random.randrange(10**6))
    args = args.parse_args()
    folder = ROOT / "target/tmp" / f"crash-load-{os.getpid()}"
    folder.mkdir(parents=True)
    (folder / "desk.kr").write_text(PROGRAM)
    shop = sqlite3.connect(folder / "shop.sqlite")
    shop.execute("CREATE TABLE entries (id INTEGER PRIMARY KEY, text TEXT, state TEXT)")
    shop.close()

    dice, kills, sent = random.Random(args.seed), 0, []
    karta = Karta(pathlib.Path(args.karta).resolve(), folder)
    karta.start()
    try:
        people = {p["name"]: p["id"] for p in json.loads(karta.ask("/api/state"))["people"]}
        until = time.monotonic() + args.seconds
        writers = [threading.Thread(target=write, args=(karta, n, people[n], until, sent))
                   for n in PEOPLE]
        for w in writers:
            w.start()
        while time.monotonic() < until:
            # Some die while they still pick up what the last one left.
            time.sleep(dice.choice([dice.uniform(0, 0.3), dice.uniform(0.3, 4)]))
            karta.kill()
            kills += 1
            karta.start()
        for w in writers:
            w.join()
        end = time.monotonic() + 30
        while (wrong := compare(folder, sent)) and time.monotonic() < end:
            time.sleep(0.5)
    finally:
        karta.kill()
    wrong = compare(folder, sent)
    print(f"{len(sent)} messages, {kills} kills, seed {args.seed}")
    if wrong:
        print("\n".join(wrong[:30]))
        sys.exit(f"{len(wrong)} things are wrong. All is kept in {folder}")
    shutil.rmtree(folder)
    print("Nothing was lost or doubled.")


if __name__ == "__main__":
    main()
