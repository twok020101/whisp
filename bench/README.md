# Measuring whisp against other apps

`apps.sh` opens each app in turn, leaves it alone, and prints a table of memory, idle CPU,
processes and size on disk. Anyone with the apps installed can run it:

```sh
bench/apps.sh Whisp OpenWhispr "Wispr Flow" Handy            # as each app opens
bench/apps.sh --pause Whisp OpenWhispr "Wispr Flow" Handy    # you set the state first
```

To compare fairly:

- Measure the same state in every app. As opened, some show a window and some don't. With
  `--pause`, close every window first, or dictate one sentence in each.
- Say which state it was, and whether a local speech model was loaded. A model is most of the
  memory in any app that has one: whisp's is about 1 GB on disk and is freed after 10 idle minutes.
- Turn off other work on the Mac, and run it three times.
- Publish the first line of the output (the Mac and the macOS version) with the table.

Results, good or bad for whisp, are welcome as an issue or a pull request.

## Results

Apple M3, 16 GB, macOS 27.0.1, 22 December 2026. One run with `SETTLE=180`: each app was opened,
left alone for three minutes, then measured for 30 seconds.

| App | Version | Memory | Idle CPU | Processes | On disk |
|---|---|---|---|---|---|
| Whisp | 2.3.0 | 161 MB | 3.1% | 2 | 56 MB |
| Wispr Flow | 1.6.1865 | 822 MB | 4.3% | 14 | 624 MB |

whisp's agent was on, listening for its wake word, and its main speech model (about 1 GB) was not
loaded. The app itself is a small part of the memory; most belongs to the engine, which keeps the
wake word's model ready. One 30-second reading is too short to call the CPU difference real.

## Questions across meetings

`ask/make.py` writes made-up office meetings (English and Hindi, with guessed and unnamed voices) and
15 questions about them; `ask/score.py` asks the questions and checks what came back. Nobody's real
meetings are needed, and the config below keeps whisp away from yours.

```bash
python3 bench/ask/make.py /tmp/ask 40
printf '[meeting]\nnotes_dir = "/tmp/ask"\nmy_name = "Kabir"\n' > /tmp/ask.toml
python3 bench/ask/score.py target/release/whisp /tmp/ask /tmp/ask.toml --passages   # only what is found; no model
python3 bench/ask/score.py target/release/whisp /tmp/ask /tmp/ask.toml              # answers from your model
```
