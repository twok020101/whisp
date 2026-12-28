#!/usr/bin/env python3
"""python3 score.py WHISP DIR [CONFIG]  asks every question and checks the lines and the answer."""
import glob, json, subprocess, sys, time
whisp, d = sys.argv[1:3]; cfg = sys.argv[3:4]
find = "--passages" in sys.argv; cfg = [c for c in cfg if c != "--passages"]
titles = {open(f).readline()[2:].strip() for f in glob.glob(d.rstrip("/") + "/*.md")}
good = 0; qs = json.load(open(d.rstrip("/") + "-questions.json"))
for q in qs:
    t = time.time()
    if find:
        t = subprocess.run([whisp, *(["--config", cfg[0]] if cfg else []), "notes", "ask", "--passages", q["q"]], capture_output=True, text=True).stdout
        missing = [l for l in q["lines"] if l not in t]; good += not missing
        print("ok  " if not missing else "MISS", len(t), t.count(" · transcript"), q["q"], missing); continue
    p = subprocess.run([whisp, *(["--config", cfg[0]] if cfg else []), "notes", "ask", "--json", q["q"]], capture_output=True, text=True)
    took = time.time() - t
    try: a = json.loads(p.stdout)
    except Exception: print("FAILED", q["q"], p.stderr[-300:]); continue
    said = a["text"]; held = "\n".join(s["line"] for s in a["sources"])
    missing = [l for l in q["lines"] if l not in held]
    wrong = [c for c in q["answer"] if said and not any(x in said for x in c)] + [n for n in q["never"] if n in said]
    # A meeting named in the answer that no source is from is most likely the wrong one.
    wrong += [f"names {t}" for t in sorted(titles) if t in said and t not in [s["title"] for s in a["sources"]]]
    ok = not wrong if said else not missing; good += ok
    print(f"{'ok  ' if ok else 'MISS'} {took:4.1f}s {q['q']}\n     {said or '(no model)'}\n     cited/found {len(a['sources'])}; lines not among them: {missing}; wrong: {wrong}; notes: {a['cautions']}")
print(f"{good} of {len(qs)}")
