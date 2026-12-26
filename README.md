# Magic Trackpad 2 on Linux

I just wanted the Apple Magic Trackpad 2 to feel like on mac 🤷

So here is a small Rust driver for that:

- the pointer uses Apple's acceleration curve
- scroll keeps going when you lift your fingers, in every app. Put them back to stop it
- taps, clicks and gestures are still up to your desktop

No dependencies. The driver runs as your user, not root.

## Install

```sh
./sealed.sh cargo build --offline --locked --release
```

Then go through [INSTALL.md](INSTALL.md). It needs root for a few files and one relogin. How to remove it is there too.

## Config

`~/.config/mt2d/mt2d.conf`, changes apply when you save. `~/.local/bin/mt2d template` prints all the options.

Default pointer is a bit slow for me, so I use:

```
pointer.tracking = 0.25
pointer.scale = 2.8
```

## Does it work?

On my machine: CachyOS, KDE Plasma 6 on Wayland, trackpad on USB. Bluetooth and other desktops might work, I didn't try.

AI wrote the code, I tested it and complained until it felt right. If you want to know how it works inside, it's all in [SPEC.md](SPEC.md).

## License

[0BSD](LICENSE). Do whatever you want with it.
