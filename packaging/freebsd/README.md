# FreeBSD packaging

The release ships a plain `wdm-*-freebsd-*.tar.gz` containing:

```
bin/wdm                            the application
share/applications/io.github.irisxdr.WDM.desktop   desktop entry
share/icons/hicolor/256x256/apps/io.github.irisxdr.WDM.png
```

Install system-wide:

```sh
tar -xzf wdm-*-freebsd-*.tar.gz -C /usr/local --strip-components=1
```

or into `$HOME/.local` without root.

Build requirements on FreeBSD: `rust`, `pkgconf`, X11/Wayland dev libs for egui
(`xorg`, `wayland`). Runtime needs an OpenGL-capable display (glow backend).
