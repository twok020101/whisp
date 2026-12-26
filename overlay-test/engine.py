"""Stand-in for whisp's engine: a made-up call's captions every 200 ms. Usage: engine.py <socket>"""
import json, os, socket, sys, threading, time
path = sys.argv[1]
T0 = time.time()
def cap(s): return dict(event="overlay", phase="meeting", title="Weekly sync", seconds=s, levels=[.2]*5, hands_free=False,
    text="Asha: we should send the plan by Friday\nRavi: words being said now " + "and more " * (int(s) % 4))
hidden = dict(event="overlay", phase="hidden", text="", levels=[], hands_free=False, seconds=0, title="")
def ticks(send):
    t0 = time.time()
    try:
        while True:
            t = time.time() - t0
            # a call; the screen shared for 1 s; the same call; the call over; another call; a dictation
            if t < 12: e = cap(60 + t)
            elif t < 13: e = hidden
            elif t < 16: e = cap(60 + t)
            elif t < 17: e = hidden
            elif t < 21: e = cap(t - 17)
            else: e = dict(event="overlay", phase="listening", text="", levels=[.3]*5, hands_free=True, seconds=t - 21, title="")
            send(e); time.sleep(.2)
    except OSError: pass
def serve(s):
    lock = threading.Lock()
    def send(o):
        with lock: s.sendall((json.dumps(o) + "\n").encode())
    send(dict(event="hello", version="test", ready=True))
    threading.Thread(target=ticks, args=(send,), daemon=True).start()
    for l in s.makefile():
        r = json.loads(l); c = r["cmd"]
        print(f"{time.time()-T0:.1f}s {c}", flush=True)
        d = [] if c in ("history", "permissions", "models", "llm_models", "meetings") else {} if c in ("config", "dictate") else None
        send(dict(event="reply", id=r["id"], ok=d is not None, data=d, error="not in the test engine"))
srv = socket.socket(socket.AF_UNIX); srv.bind(path); srv.listen()
while True: threading.Thread(target=serve, args=(srv.accept()[0],), daemon=True).start()
