# ttlcd: a lightweight replacement for Thermaltake "TT LCD Screen" (Linux and Windows)

**English** · [Português](README.pt-BR.md)

This fork of [b1itt3ss-creator/ttlcd](https://github.com/b1itt3ss-creator/ttlcd) adds support for the **Thermaltake MineCube 360 Ultra ARGB**, a cooler with four LCD faces. See [MineCube 360](#minecube-360).

> [!IMPORTANT]
> **Only tested with the Thermaltake TH360 V3 Ultra** (LCD on the pump, USB `264a:2348`, 720×720, firmware V1.0.6) and the **Thermaltake MineCube 360 Ultra ARGB** (four LCD faces, USB `264a:22c5`, 720×720 each, firmware V1.0.10). The MineCube has only been tested on Windows.
> Other Thermaltake coolers and panels supported by TT LCD Screen may use the same protocol, but they have **not been tested**. Use them at your own risk, and feel free to report results in the Issues.

![The editor with the Cube pane](docs/images/editor.png)

ttlcd is an editor and streamer for the Thermaltake AIO water-cooler LCD (USB `264a:2348`, 720×720), written in Rust.
The program itself is a single file: ~7 MB on Windows and ~11 MB on Linux, with no runtime to install.
The USB protocol was reverse-engineered from the official app and is documented in [docs/PROTOCOL.md](docs/PROTOCOL.md).

|                       | TT LCD Screen (official) | ttlcd |
|-----------------------|--------------------------|-------|
| Install size          | ~480 MB (Electron, ffmpeg, OpenCV…) | ~7–11 MB program (+ ffmpeg and LibreHardwareMonitor in the package) |
| RAM while streaming   | hundreds of MB           | ~50 MB in the background, ~110 MB with the editor open |
| Linux                 | no                       | yes |
| Video on the panel    | yes                      | yes, steady 60 fps with adaptive quality |

## Features

- **Full visual editor**. What you see is exactly what goes to the LCD, because both use the same renderer.
  - Widgets: text with sensor variables (`{cpu.temp:u}`), sensor, clock/date (several languages), circular gauge, bar, history graph, image, GIF/video, rectangle, circle and line.
  - Mouse editing: move, resize and rotate; multi-select and box select; smart alignment guides; grid with snapping; zoom and pan.
  - Layers: reorder, show/hide, lock, rename with a double click. Align and distribute multiple items.
  - Copy, paste and duplicate. Undo/redo (200 steps). Autosave.
  - Text style: any system font or the built-in Montserrat/Rajdhani, color with transparency, bold, alignment, spacing, shadow with blur, outline.
  - Gauges and bars: value range, angles, thickness, and a color gradient driven by the value.
- **Media ("upload")**: images, GIFs and videos (mp4, mkv, webm, mov…) as the background or as widgets. Drop files on the window and they are copied into the theme.
- **Themes**: many themes, switched with one click. Duplicate, rename, export/import (a folder with `theme.json` plus its media). Three built-in themes are included.
- **Languages**: the interface is in English (default) or Portuguese. Change it in Settings → Language.
- **Panel controls**: brightness, rotation 0/90/180/270, screen on/off, streaming on/off, automatic reconnection, and waking the screen (`power resume`) the way the official app does. Settings → Top bar can hide the panel's serial number and firmware version.
- **MineCube 360**: four faces, each with its own theme, a live 3D Cube pane, boot and standby videos stored on the faces, and wrap-around videos. See [MineCube 360](#minecube-360).
- **Sensors**: CPU (total and per-core usage, frequency), RAM, swap, network, disks, and NVIDIA GPUs (temperature, usage, VRAM, power, fan, clocks).
  - Linux: everything from hwmon (temperatures, fans, pump, power, voltages, AMD GPUs).
  - Windows: temperatures and fans via the bundled LibreHardwareMonitor, via HWiNFO, or via the sensor library of an installed TT LCD Screen.
- **Background mode**: `ttlcd --headless` streams without a window. It can start with the system, and closing the editor can keep streaming in the background.
- **Tray icon** (like Steam/Discord): minimizing the editor sends it to the tray. Click the icon to bring it back; right-click for "Open editor", "Turn screen off/on" and "Quit". The icon is also there in background mode.
- **Single instance**: opening the editor while the background mode is running makes the background mode hand the panel over. `ttlcd ctl suspend|resume|reload|quit` controls the running instance.

## MineCube 360

The MineCube 360 Ultra ARGB has four 720×720 LCD faces on its pump head. Each face is its own USB device. ttlcd finds all four and names them by their position on the cube: **Front**, **Right**, **Top** and **Left**.

### Faces and themes

The tabs in the top bar pick the face you are editing. A face tab (Front, Right, Top or Left) edits that face only; **All** edits every face at once.

Each face shows its own theme, and plain themes such as Clock or Minimal are never changed by an edit on the cube:

- Picking a theme on a tab shows it on that tab's faces. Nothing is copied.
- The first edit makes a copy for the tab: "Clock (Front)" on a face tab, "Clock (All)" on the All tab. The edit goes to the copy, so the plain theme and the other faces stay as they were.
- The theme list shows the plain themes plus the current tab's own copies. To delete a tab's copy, delete it from that tab.
- At startup, copies that no face shows and that match another theme exactly are deleted.

Each face keeps the rotation Thermaltake set for its position, so the rotation control is hidden on a MineCube.

### Cube pane

The Cube pane at the top of the left panel shows a 3D cube with the live picture of each face, as it sits on the cooler.

- Drag to turn the cube. Double-click to reset the view.
- Click a side, or a face tab, to select that face. The cube turns to show it.
- The selected side has a solid green outline, and the side facing you a dashed one. On the All tab every visible screen side is outlined.
- The line under the cube names the side facing you and the selected side, merged into one label when they are the same.
- A face paused on its standby video is drawn dark and marked "standby".

The Cube pane, the face tabs, the Panel → Face videos item and the Face videos window only appear when ttlcd starts with a cube connected, and hide about 5 seconds after the cube stops answering. A cube plugged in after ttlcd starts shows up after a restart of ttlcd.

### Putting videos on the cube

Each face stores two videos of its own:

- **Boot** plays once when the cube powers on.
- **Standby** plays whenever nothing is streaming to the face: after the boot video, when ttlcd or another app stops streaming, and while the computer sleeps.

Close TT LCD Screen and SignalRGB first. ttlcd refuses to upload while either is streaming to the faces, because their frames would corrupt the upload.

![The Face videos window](docs/images/face-videos.png)

In the editor:

1. Open **Panel → Face videos**.
2. On a face's row, or the **All faces** row, click **Boot video** or **Standby video**. Pick one of:
   - **From a file...**: any MP4 that matches the video format below.
   - **TT videos**: the videos that come with TT LCD Screen, if it is installed.
   - **TT four-face sets** (All faces row only): TT's matching sets, one video per face.
3. Wait for "file stored" in the log under the buttons.
   - After a **standby** upload the faces stay paused, so the new video shows right away. Click **Resume streaming** to go back to your themes.
   - After a **boot** upload the faces restart together, play the new boot video once, then go back to what they were doing.

**Restart** reboots the face, or all four together on the All faces row. **Sync standby** (All faces row) restarts the standby video on every face at the same moment and keeps the faces paused, so a video that wraps around the cube lines up.

From the command line, with the editor closed:

```
ttlcd-cli standby all loop.mp4
ttlcd-cli logo front intro.mp4
```

**Video format.** Boot and standby videos must match what TT LCD Screen itself uses: MP4, H.264 Main or High profile, 720×720 or 1920×1920, 30 fps or lower, AAC audio or no audio. ttlcd checks the file before it sends anything to the cube; every video that ships with TT LCD Screen passes. To make any video fit, crop it to a centered square and convert it with ffmpeg:

```
ffmpeg -i in.mp4 -vf "scale=720:720:force_original_aspect_ratio=increase,crop=720:720" -r 30 -c:v libx264 -profile:v high -pix_fmt yuv420p -an -movflags +faststart out.mp4
```

### Wrap-around videos

`ttlcd-cli split` cuts one video laid out as an unfolded cube into the four face videos, so one picture wraps around the cube. The input is 3:2, ideally 2160×1440 (other 3:2 sizes are scaled):

![Unfolded-cube layout](docs/images/wrap-layout.png)

- The bottom row is Left, Front, Right, left to right, as you face the cube.
- Top sits above Front. Its bottom edge is the edge that touches Front.
- Every tile is upright, as you see it from the front.
- The empty corners are ignored.

```
ttlcd-cli split cube.mp4 out
ttlcd-cli standby front out\front.mp4
ttlcd-cli standby right out\right.mp4
ttlcd-cli standby top out\top.mp4
ttlcd-cli standby left out\left.mp4
ttlcd-cli sync all
```

`split` writes `front.mp4`, `right.mp4`, `top.mp4` and `left.mp4` in the face format and checks each one. It needs `ffmpeg` and `ffprobe` on PATH. `sync all` starts the four standby videos together, so the picture lines up across the edges.

The layout was set up on a cube mounted with its blank side facing down. A cube mounted another way may need its faces assigned differently.

### How the faces behave

- At power-on each face plays its boot video, then its standby video.
- While an app streams to a face, the face shows the stream. When the stream stops, the standby video starts again.
- Standby videos loop on each face separately, so faces that start at different times drift apart. Even after a reboot of all four, one face can start about a second late. **Sync standby** (or `ttlcd-cli sync all`) lines them up again: it briefly shows black on every face, then restarts all four standby videos at the same moment.

### What ttlcd sends to the cube

- **Streaming:** live JPEG frames, brightness and screen on/off, as TT LCD Screen does.
- **Videos:** the boot and standby uploads, and the face reboot used by Restart and after a boot upload.
- **Never:** firmware updates, recovery, factory test, deleting media, or changing a face's rotation.

### Known limits

- Only Windows has been tested with the MineCube.
- Adding an image or video to a plain theme on a face tab copies the file into the plain theme's folder before the tab's copy is made. The plain theme does not change, but its folder keeps the unused file.
- The Cube pane cannot play a paused face's standby video, so it draws the face dark instead.
- The wrap-around layout is set for a cube mounted with its blank side facing down.

## Download

This fork's **[Releases](https://github.com/jedis00/ttlcd/releases/latest)** have one Windows package, with MineCube support:

| Package | Contents |
|---|---|
| `ttlcd-…-windows-x64.zip` | `ttlcd.exe` (editor), `ttlcd-cli.exe` (commands), `ffmpeg.exe` (videos), licenses |

The upstream packages, without MineCube support, are on the **[upstream Releases](https://github.com/b1itt3ss-creator/ttlcd/releases/latest)**. They include everything needed; nothing else is downloaded later.

| Package | Contents |
|---|---|
| `ttlcd-…-windows-x64-setup.exe` | **Windows installer**: the same files as the zip, Start menu shortcut, optional start with Windows, uninstaller |
| `ttlcd-…-windows-x64.zip` | `ttlcd.exe`, `ffmpeg.exe` (videos), `sensores/` (LibreHardwareMonitor, for the CPU temperature) |
| `ttlcd-…-x86_64.AppImage` | **Linux, single file**: `ttlcd` + `ffmpeg`. Just make it executable and run it |
| `ttlcd-…-linux-x64.tar.gz` | `ttlcd`, `ffmpeg` and the installer (menu entry, udev rule, service) |

## Windows

1. Run `ttlcd-…-windows-x64-setup.exe` (no admin needed: it installs in `%LOCALAPPDATA%\Programs\ttlcd` and can start ttlcd with Windows), or extract the zip to a folder (for example `C:\Programs\ttlcd`) and open `ttlcd.exe`.
2. Close the official TT LCD Screen first, and SignalRGB if it drives the panel. Only one program can use the panel at a time.
3. **CPU temperature**: Windows only exposes it to a hardware driver.
   - If TT LCD Screen is installed, ttlcd reads sensors through the sensor library that ships with it, and needs no other driver or program. The first reading takes about 3 seconds after start; these sensors show up as `bymon.*` in `ttlcd sensors`.
   - Otherwise, on first run, ttlcd offers **"Enable CPU temperature"**:
     - Windows asks for administrator permission **only once**.
     - The bundled LibreHardwareMonitor then starts with Windows, minimized and reachable only from this PC.
     - The first time, it asks to install the PawnIO driver; accept it.

   After that, CPU, motherboard, fan and pump readings show up on their own. ttlcd can also read from HWiNFO (*Shared Memory Support*) if you prefer it.
4. **Start with Windows**: in Settings, check "start with the system". This runs `ttlcd.exe --headless`.
5. **Commands**: `ttlcd.exe` opens no console. For the commands under [Command line](#command-line), use `ttlcd-cli.exe`, the same program built as a console app, so its output shows in the terminal. It never opens the editor: with no command, `help`, `--help` or `-h` it prints the help, and `--headless` runs without a tray icon (stop it with Ctrl+C or `ttlcd-cli ctl quit`).

Data is stored in `%APPDATA%\ttlcd`.

## Linux

**AppImage (easiest):** download `ttlcd-…-x86_64.AppImage`, then:

```bash
chmod +x ttlcd-*-x86_64.AppImage
./ttlcd-*-x86_64.AppImage
```

On first run, if your user cannot open the LCD yet, ttlcd shows **"Grant USB access"**. It installs the udev rule after asking for your password once (polkit). Tools like Gear Lever or AppImageLauncher can add it to your app menu.

**Installer (tar.gz):**

```bash
tar -xzf ttlcd-*-linux-x64.tar.gz && cd ttlcd-*-linux-x64
sh install.sh                          # ttlcd + ffmpeg, menu entry, udev rule (asks for sudo once)
sh install.sh --service --sleep-hook   # optional: user service + turn the panel off on suspend
```

- The only requirement is glibc ≥ 2.28. X11/Wayland, OpenGL and NVML are loaded at runtime when present.
- Temperatures come straight from the kernel (hwmon); no extra program is needed.
- Without the udev rule, the LCD can only be opened as root.
- To run without installing: `chmod +x ttlcd && ./ttlcd`.

## Command line

```
ttlcd                         editor
ttlcd --headless [--theme ID] stream only (service)
ttlcd list | info | themes | sensors
ttlcd render ID out.png       render a theme (test)
ttlcd ctl suspend|resume|reload|quit
ttlcd --lang en|pt            interface language
```

MineCube commands. `<face>` is `front`, `right`, `top`, `left` or `all`:

```
ttlcd logo <face> <video.mp4>      set the boot video
ttlcd standby <face> <video.mp4>   set the standby video
ttlcd reboot <face>                restart faces (all restart together)
ttlcd sync <face>                  restart the standby videos in step
ttlcd split <cube.mp4> <dir>       cut a wrap-around video into four face videos (needs ffmpeg)
```

`logo`, `standby`, `reboot` and `sync` refuse to run while the editor, TT LCD Screen or SignalRGB is using the faces. On Windows, run them as `ttlcd-cli`.

## Text variables

- `{cpu.temp}` shows the value, `{cpu.temp:1}` shows one decimal, and `{gpu.usage:u}` adds the unit.
- `{time:%H:%M}` and `{date:%d/%m}` show the time and date.
- Sensor IDs appear in the sensor picker (hover over an entry) and in the output of `ttlcd sensors`.

## Building

```bash
cargo build --release                 # Linux or Windows (MSVC)
cargo test                            # byte-exact tests against real traffic from the official app
```

- With the GNU toolchain on Windows and no Visual Studio, put WinLibs on PATH. It is only needed for `dlltool` and a few import libraries; `build.rs` handles the rest.
- The Linux binary can also be built from Windows: `cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.28`.
- The Windows binaries can also be built from Linux with MinGW: `cargo build --release --target x86_64-pc-windows-gnu`. This produces `ttlcd.exe` and `ttlcd-cli.exe`, and embeds the app icon from `assets/ttlcd.ico` with `x86_64-w64-mingw32-windres`. `ttlcd icon out.png <size>` renders the icon at any size.
- Release packages: `packaging/make-release.ps1` (Windows + Linux tar.gz) and `packaging/linux/make-appimage.sh` (AppImage).

## Layout

```
src/protocol.rs   control frames (0x5A, byte stuffing, checksum) and JPEG blocks (0x5C)
src/hid/          HID without C dependencies: hidraw (Linux), SetupAPI/HID.dll (Windows)
src/device.rs     panel thread: handshake, wake-up, real-time mode, keep-alive, reconnection
src/faces.rs      MineCube faces: one panel thread and engine per face, per-face themes
src/logo.rs       MineCube boot/standby video upload, reboot, standby sync
src/mp4spec.rs    checks a video against the face format
src/split.rs      cuts an unfolded-cube video into four face videos
src/render/       renderer (tiny-skia + ab_glyph), media (image, GIF, video via ffmpeg)
src/engine.rs     deadline-paced frames, adaptive JPEG quality, preview
src/sensors/      sysinfo, hwmon, NVML, LibreHardwareMonitor, HWiNFO, TT LCD Screen's sensor library
src/gui/          editor (egui): canvas, properties, layers, themes, Cube pane, Face videos window
src/i18n.rs       English / Portuguese
```

## Credits

Developed by [b1itt3ss-creator](https://github.com/b1itt3ss-creator), with the reverse engineering and code done together with Claude (Anthropic).

MineCube 360 support added by [jedis00](https://github.com/jedis00).
