# Saifu icon

`saifu.svg` is the source: a simple wallet whose clasp is a triangle pointing right (a wallet
that acts by itself), lime `#dcf393` on the app's green `#254c39`. Shapes that are only filled
say `stroke="none"`, because ImageMagick's renderer otherwise outlines them in black. The app draws the same shape inline
(`Logo` in `src/widgets.rs`); keep the two in step.

The other files are made from it with ImageMagick:

```bash
for s in 32 64 128 256 512; do
  convert -background none -density 768 saifu.svg -resize ${s}x${s} -depth 8 PNG32:${s}x${s}.png
done
cp 256x256.png 128x128@2x.png
convert -background none -density 768 saifu.svg -depth 8 -define icon:auto-resize=256,128,64,48,32,16 icon.ico
convert 256x256.png -depth 8 rgba:window-256.rgba   # the window and taskbar icon (src/main.rs)
```

`Dioxus.toml` hands the PNGs and `icon.ico` to `dx bundle` for installers and app launchers.
