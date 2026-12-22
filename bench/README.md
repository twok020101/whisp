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
