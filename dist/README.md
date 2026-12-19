# NueralScreenRust — NeuralScreen Rust rewrite + DLSS Frame Generation on RTX 20/30/40/50

**Distributers: DeepAi and DeepSeek V4.1 Flash 1214**

This folder is a standalone, clean-room **Rust rewrite** of NeuralScreen v2.7.3's
frontend, talking to the original compiled C++ worker/runtimes, with an in-memory
patch that makes **DLSS Frame Generation (DLSS-G) work on RTX 20-series (Turing,
sm_75), RTX 30-series (Ampere, sm_86), and keeps RTX 40/50 (Ada sm_89 / Blackwell
sm_120) working natively**. Verified on an RTX 3090 (sm_86, driver 621.47).

The overlay menu is a faithful reproduction of the original NeuralScreen menu
(`app/overlay_ui.py` + `app/display.py`): same palette (light/dark/contrast),
IBM Plex Sans/Mono faces, 1440p base units, status line, state tiles, FG
multiplier group, profile drop-down, sliders with number cells and rulers,
fold-outs (Network, Fine tuning, Camera, Colour, Source and comparison), action
strip, danger footer, collapsed bar, rate badge and alerts.

```
NeuralScreenRust.exe      Rust frontend: original-style overlay menu, hotkeys, worker protocol
ns_fg_patch.dll       Injected into the worker: DLSS-G sm_89 PTX -> local SM (sm_75/sm_86)
native\               Copy the original worker + NVIDIA runtimes here from NeuralScreen v2.7.3
  (NOT redistributed in this repository: NVIDIA proprietary binaries, >100 MB)
  nvngx.dll           The C++ worker (must keep this exact filename for NGX Init_Ext)
  nvngx_dlssnr.dll    NR runtime 310.8 (universal, works on Ampere via worker's arch spoof)
  nvngx_dlssg.dll     DLSS-G 310.9.16 (patched in memory on RTX 20/30)
  libraries\          BYO NR runtime 310.9.16 (tried only with NS_NR_PREFER_BYO=1)
  Spout.dll, ...      Kept for completeness (unused by this frontend)
fonts\                IBM Plex Sans/Mono (OFL) — the original menu's shipped faces
config.json           Active configuration (compatible with the Python config keys)
config.default.json   Original defaults
```

The desktop build also installs `NeuralScreenRust.exe` and a `NeuralScreenRust.lnk`
shortcut on the Desktop; the exe finds `C:\Users\<name>\Downloads\NeuralScreen-Rust`
automatically for its `native\` folder and config.

## Quick start

1. Double-click `NeuralScreenRust.exe`.
2. The menu opens on start (Num2 toggles it). Frame Generation is already enabled
   in the supplied `config.json` (`frame_generation: true`, `frame_multiplier: 2`).
3. The worker needs roughly 5 seconds to initialize NGX and ~120 warm-up frames
   (about 3-4 seconds at 1080p). After that the status line shows `processing`
   with `NR`/`FG` readings (e.g. `FG 79 (40.2)`), and the FG tile shows `×2`.
4. Close the menu with **Num2** (or the `—` minimise icon in the title bar).
   While the menu is closed the overlay draws nothing unless `fps_overlay` is set
   to a corner (`tl`/`tr`/`bl`/`br`) in `config.json`; the rate badge is click-
   through and excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`), so the
   worker's desktop capture and Frame Generation see the real desktop.
5. Use the `mini` icon in the title bar to collapse the menu into the compact
   top bar; the same icon expands it again.

> **Num Lock must be ON** for the numpad hotkeys (Num1/Num2/Num4/Num6/Num7), the
> same requirement as the original NeuralScreen v2.7.3.

### Hotkeys

| Key | Action |
| --- | --- |
| `Num1` | Toggle Neural Rendering (NR) on/off |
| `Num2` | Show/hide menu (menu is interactive; outside the panel clicks pass through) |
| `Num3` | Screenshot (not available in this frontend yet) |
| `Num4` / `Num6` | Processing resolution down / up (persisted, restarts worker) |
| `Num5` | One-window mode: capture the window under the cursor (or focused window); press again for fullscreen |
| `Num7` | Toggle DLSS Frame Generation on/off |
| `Num8` | Toggle Camera on/off |
| `Numplus` / `Numminus` | NR passes up / down |
| `Num0` | Recording (not available in this frontend yet) |
| `Ctrl+Alt+Q` | Quit (gracefully shuts the worker down) |

Hotkeys use `RegisterHotKey` plus a `GetAsyncKeyState` polling fallback, matching
the original design so keys still work when a game grabs the keyboard. Every
binding can be remapped or cleared in **Settings → Keys** (stored in the
`hotkeys` object of `config.json`); **Global hotkeys** releases all keys while
off.

### Menu controls

- **Status line**: state dot, `processing` / `frame generation` / `not
  processing`, GPU name, right-anchored mono readings (`NR`, `FG`).
- **Tiles**: `RTX VSR`, `NR`, `FG` (shows the live multiplier ×n or Off),
  `Boost`, `Reflex 2`, `Camera`. **RTX VSR** (first tile at the top) shows and
  toggles the real NVIDIA driver **RTX Video Super Resolution** setting: it
  talks to the same `nvcpl.dll` Control Panel/NVIDIA App setting API
  (`NVCPLAPI_SETTING_VIDEO_SUPER_RESOLUTION_VALUE`, loaded dynamically from
  `NVIDIA App\NvCpl\nvcpl.dll`) and toggles Off ↔ Auto (or the last enabled
  quality Q1–Q4). The tile reads the live driver value (`Auto`, `Q1`–`Q4`,
  `Off`, or `N/A` when NVIDIA App/`nvcpl.dll` is missing or the GPU does not
  support VSR) and refreshes about once a second. RTX Video Super Resolution is
  a driver-level video feature: it only affects video played in supported
  applications (browsers, VLC, etc.) and cannot be forced onto arbitrary
  captured windows by NeuralScreen; the tile controls NVIDIA's actual setting,
  while NeuralScreen's own NR upscaling is controlled by the `NR` tile. It also
  only runs on GPU-decoded/composited video that is displayed larger than its
  source resolution, so enabling VSR automatically turns on hardware
  acceleration in Chrome/Edge/Brave/Chromium when that preference was disabled
  and tells you to restart the browser to apply it.
- **Reflex 2** toggles NeuralScreen's low-latency worker
  mode (`reflex2` in `config.json`, default off) **live, without restarting the
  worker**: the worker CPU priority switch applies immediately and the next
  worker spawn uses `NS_GPU_QUEUE_PRIORITY=high`, `NS_GPU_PRIORITY=high`
  (the worker logs what Windows actually grants, e.g.
  `[gpu] command queue priority high` / `[gpu] GPU scheduling priority high`).
  Not restarting the worker keeps the present window alive, so toggling the
  tile no longer drops the screen to the bare desktop during the ~8 s NGX
  warm-up. NVIDIA Reflex 2 Frame Warp itself is a game-side integration
  (Streamline / Reflex SDK camera + predicted-camera data and swapchain hooks)
  and cannot be forced into arbitrary games by a screen-capture overlay; in
  games that support Reflex 2, enable Reflex 2 in the game's own graphics
  settings too.
- **DLSS 4.5 FG**: multiplier group ×2..×6; picking a step turns FG on. When
  **FG matched to the display** is on, the hint under the row shows
  `matched to the display: xN (up to xM)` and the tile shows the step actually
  in force; the chosen multiplier is the ceiling.
- **Profile**: built-in profiles (`Faithful`, `Natural`, `Strong / Cinematic`,
  `Extreme / Overdrive`) plus saved presets, with a `modified — revert` link.
- **Intensity** slider with the profile default mark.
- **Network** fold: protect the interface in FG (worker `GRAY` luminance channel
  + the original 320x180 still-interface detector, rectangles sent to the worker
  via `UIRC`), FG Lite (preset C), FG matched to the display (ported
  `fg_auto.py`: `best_multiplier` + `Chooser` with 4 s first hold / 2 s hold /
  1.10 keep margin / 5 fps floor, refresh rate from `EnumDisplaySettingsW`, source
  rate from `OUT_STATUS_FRESH` replies, ceiling lowered live), frame limit
  (30/60/custom/unlimited + custom slider), NR
  resolution slider and NR passes (1–4) under Boost, plus **Own set for passes
  2+** (per-pass style and intensity/tone/structure/skin sliders, sent live via
  `PPRM`/`PAAP`) when passes ≥ 2.
- **Fine tuning** fold: Model (Default/Natural/Cinematic), NR preset (Auto/A/B
  on the libraries runtime, or `one model` on the bundled 310.8 runtime), Local
  tone, Local structure, Skin structure, Save/Delete/Rename preset.
- **Camera** fold: Fisheye, field of view, webcam noise, vignette, chromatic
  aberration, small sensor, soft corners (sent live via `LENS`/`LNAK`).
- **Colour** fold: saturation, exposure, contrast, warmth, tint (sent via `LENS`).
- **Source and comparison** fold: Fullscreen/Window mode segmented control.
  Window mode opens the window picker (title-sorted list, Refresh list, hover
  outlines the real window frame); while a window is captured the fold also
  shows its title and processing resolution (click to pick another window) and
  a **Borderless, full monitor** / **Restore the frame** button. Before/after
  wipe (`split` flag in `FRM1`).
- **Action strip**: Screenshot, Record, Convert (visual parity; see limitations).
- **Footer**: Quit and unload from memory (danger action).
- **Gear → Settings page** (faithful to the original four-tab settings screen,
  with the `min`/`x` header icons and `Back` footer):
  - **Capture**: monitor chooser (enumerated with `EnumDisplayMonitors`), GPU
    readout, HDR compatibility, Follow the focused window (implemented for
    window mode: a foreign focused window kept for 2.5 s is captured after an
    8 s minimum gap, games and shell windows excluded), Motion estimation
    (NVOFA/CPU DIS), Screenshot saving/format, screenshot folder picker.
  - **Media**: recording folder picker + folder system dialog, Record on the GPU,
    Record audio, recording codec, Spout2 output, Recording indicator, Frame
    counter corner selector (applies live), Convert a file…, and all file
    conversion options (destination, folder, codec, quality, image format, audio).
  - **Keys**: Global hotkeys master switch, all 12 remappable actions with click-
    to-capture key fields (Backspace/Escape clears, invalid/unsafe bindings show
    `key combination not recognised`), and the original keys hint.
  - **Program**: Open menu on launch, Autostart with Windows (HKCU Run registry
    value), Minimise/Close to tray, Keep full speed when hidden, Dim while
    rebuilding, Language selector (12 languages persisted), Theme
    (light/dark/contrast, applies live), Notifications (all/errors/none),
    Process priority (normal/above normal/high, applied to the UI and worker),
    UI Scale (80–130%), and About rows (version, GPU, driver, Windows,
    compatibility) plus Create/Open diagnostic package and channel link.
- Sliders step in 0.05 units (whole fps/degrees where appropriate), title bar
  drags the panel, corner grip scales it, bottom edge resizes height. **Mouse
  wheel scrolling, tile/button clicks and dragging now work** even though the
  overlay is never the foreground window and fullscreen games can hold mouse
  capture: a low-level `WH_MOUSE_LL` hook in `winutil.rs` captures wheel and
  left-button input over the open panel, feeds cursor position/button state to
  the layout, and swallows the physical click so it does not leak into the
  game underneath. Fold state, scale, offsets,
  theme, language, hotkey overrides, settings-page options and lens/colour
  settings persist in `config.json`.

### Window mode (single-window capture)

- Press **Num5** over a window (or focus it and press Num5 while the cursor is
  on the desktop) to capture just that window; **Source → Window mode** opens
  the picker. Selecting a window sends `WGCW` to the worker, which switches the
  capture channel from Desktop Duplication (`DDA1`) to Windows Graphics Capture
  for the window's DWM extended frame size. The real capture size returned by
  the worker in `WGAK` is authoritative and rebuilds the session if it differs.
- The picker is sorted by title, includes minimised windows (restored when
  picked), excludes our own/worker windows, desktop layers and owned/tool/cloaked
  windows, and has **Back** / **Refresh list** buttons. Hovering a row draws the
  real window's outer rectangle over the desktop.
- While active, the Source fold shows the captured window's title and processing
  resolution (click that row to pick another window) plus **Borderless, full
  monitor** / **Restore the frame**. Borderless saves the original style,
  rectangle and maximised state and restores them on toggle-off, when switching
  targets, and on quit/engine exit.
- Resizing the captured window (more than 2 px, held for 0.5 s) rebuilds the
  worker session at the new frame size. Closing the window, WGC refusal or a
  frame below 64 px returns to fullscreen automatically. While the target is
  minimised, worker capture goes quiet and the overlay hides unless the menu is
  open.
- With **Follow the focused window** enabled (Settings → Capture), a valid
  foreign window held in the foreground for 2.5 s becomes the new target after
  an 8 s minimum interval (menu must be closed).
- In window mode the overlay is **not** excluded from capture, so the HUD is
  part of the captured window's output; in fullscreen mode the affinity stays
  `WDA_EXCLUDEFROMCAPTURE`.
- Logs: `[rs] window mode on: 'title' (0xHWND) WxH`, `[wgc] capturing window ...`,
  `[rs] WGCW ok: WxH (single window 'title')`, `[rs] window resized ...`,
  `[rs] captured window closed - back to fullscreen`, and
  `[main] follow: 0x... kept the focus 2.5 s - capturing it (...)`.

### Command line

```
NeuralScreenRust.exe [--app-dir DIR] [--config FILE] [--headless SECONDS] [--version]
```

`--headless N` runs the engine without the GUI for N seconds and prints status
lines (also written to `headless-status.log` in the app directory); useful for
diagnostics and automated tests.

Logs (in the app directory):
- `NeuralScreen-rs.log` — Rust frontend + full worker stderr
- `ns_fg_patch.log` — hook install, detected local SM and each fatbin retargeted

### Environment variables

- `NS_NR_PREFER_BYO=1` — prefer `native\libraries\nvngx_dlssnr.dll` (310.9.16)
  over the bundled 310.8 runtime. On Ampere the worker rejects it and falls back
  to the bundled universal runtime on its own.
- `NS_RS_ALLOW_CAPTURE=1` — **debug only**: do not hide the overlay from screen
  capture (for taking UI screenshots). Leave unset for normal use.
- `NS_FG_TARGET_SM=75|86` — force the DLSS-G PTX retarget SM (default is read
  from the local CUDA device; falls back to sm_75 if CUDA is unavailable).
- `NS_FG_PATCH_DEBUG=0` — silence the patch log (default is enabled by the app).
- Worker-side variables inherited from the original worker are still honoured
  (`NS_NR_SMALL`, `NS_NR_RESIDUAL`, `NS_NR_PRESET`, `NS_ARCH_SPOOF=0`,
  `NS_NR_NO_BYO=1`). The Rust engine sets `NS_NR_NO_BYO=1` by default.

## How the original works (reverse-engineering summary)

NeuralScreen v2.7.3 is a Python frontend plus a compiled C++ worker:

- `native\nvngx.dll --live` is the worker (`dlss5-feed-host64`). It loads the
  NVIDIA NGX runtimes, creates a standalone D3D12 device, captures the desktop
  with Desktop Duplication (DDA), runs DLSS NR (feature 18) and optionally DLSS-G,
  and presents the result in its own topmost overlay window.
- Communication is a little-endian binary protocol over stdin/stdout:
  - `HEADER` (`<10I4f2I`, magic `'D5V3'` = `0x33563544`) → `CACK` (`<4Iq`)
  - `MOTS` → `MACK`, `WNDO` → `WACK`, `DDA1` → `DACK`
  - `RNSZ` (live NR resolution/parameter resize, same 64-byte layout) → `RACK`
  - `PPRM` (`<4I4fq`: magic, flags, style, auto_mask, 4 floats, pts) → `PAAP`:
    per-pass NR parameters for passes 2..N (enabled flag `0x1`)
  - `LENS` (`<IIffqffffff` + pad = 48 bytes) → `LNAK`: camera/colour grading
    (flags: on `0x1`, bend `0x2`, soft 6 bits <<2, vignette <<8, aberration <<16,
    sensor <<24; fov/noise + saturation/exposure/contrast/warmth/tint)
  - `GRAY` (`<4Iq64s`) → `GACK`: reverse luminance mapping the worker writes
    the 320x180 desktop downsample into (used by FG interface protection).
  - `UIRC` (`<4Iq128H`, no reply): up to 32 still-interface rectangles in
    1/65535ths of the frame; the worker shows the real frame's pixels there.
  - per-frame `FRM1` (`<4Iq`) → `OUT1` (`<5Iq`: magic, index, status, bytes,
    ngx_result, pts). Status bits: OK=1, FRESH=2, SCENE=4, SCENE_CUT=8. In DDA
    + worker-present + `NO_COLOR` mode no pixels travel; `OUT1` carries status
    only (`ngx_result=0` means success; only `0xBAD00000`-range values are NGX
    errors).
  - Frame flags used: `NO_COLOR=0x8`, `BYPASS=0x10`, `SPLIT=0x20` (fraction in
    bits 16..31), `MOTION_SMALL=0x4`, `WORKER_SCENE=0x4000`, `EARLY_REPLY=0x2000`,
    FG explicit `0x800`, FG on `0x100`, multiplier `(mult-2)<<9`, high multiplier
    bit `0x8000`, FG Lite `0x40`.
- **NR on Ampere**: the worker patches `NvAPI_GPU_GetArchInfo` in its own
  process, spoofing Ampere arch `0x170` to Blackwell `0x1B0`, so the leaked
  universal NR runtime 310.8 (`native\nvngx_dlssnr.dll`) creates feature 18 on
  sm_86. The Rust frontend keeps this behaviour by using the bundled runtime
  (`NS_NR_NO_BYO=1`); the worker logs `architecture 0x170 (spoofed ...)`.

## How DLSS Frame Generation works on RTX 20/30/40/50

Root cause found by disassembling `nvngx_dlssg.dll` and tracing the NGX/D3D12
calls from the worker (RTX 30):

- The DLSS-G 310.9.16 runtime's fatbins contain sm_86 cubins only for the small
  DL net kernels. The **optical-flow, blend, and menu kernels have no sm_86 cubin**
  — only sm_89 / sm_120 ELF cubins plus embedded PTX (some packpayloads are
  LZ4/quicklz-compressed; the sm_89 PTX is found in the raw payload).
- On an Ampere GPU the driver's `NvAPI_D3D12_CreateCuModule` (nvapi query
  interface id `0xAD1A677D`) is asked to load those fatbins. Since there is no
  compatible cubin and the PTX target is `sm_89`, the driver returns `-1`:
  `NGXCubinD3D12::CreateKernel ... failed` → `CreateFeature` returns
  `0xBAD00002` (PlatformError) → Frame Generation falls back to off.

Fix (`ns_fg_patch.dll`, injected into the worker before NGX initializes):

1. Hook `nvapi64.dll!nvapi_QueryInterface` (12-byte prologue copied into a
   trampoline, replaced with `mov rax, hook_qi; jmp rax`).
2. For QI id `0xAD1A677D`, return a wrapper around the real
   `NvAPI_D3D12_CreateCuModule`.
3. Determine the local GPU compute capability at runtime via `nvcuda.dll`
   (`cuDeviceGetAttribute` SM major/minor; `NS_FG_TARGET_SM` overrides). On
   RTX 20 -> sm_75, RTX 30 -> sm_86; on RTX 40/50 (sm ≥ 89) the hook passes
   every fatbin through untouched.
4. For sm < 89: parse each fatbin (`50 ED 55 BA`, 16-byte header, entries with
   kind 1=PTX / 2=ELF cubin). If there is no compatible cubin (`e_flags` ≤
   target SM), rebuild a single-entry fatbin from the embedded `sm_89` PTX:
   - set the fatbin entry header's SM architecture word at `+28` to the target,
   - rewrite `.target sm_89` → `.target sm_NN` in the PTX text,
   - pass the new buffer to the real driver call (buffers kept alive for the
     process lifetime).
5. The NVIDIA driver JIT-compiles the retargeted PTX for the local GPU.
   On RTX 3090: `Init_Ext -> 0x00000001`, `2x enabled at 1920x1080, format=28`,
   60+ DLSS-G fatbins retargeted to sm_86, generated frames presented.

Nothing on disk is modified; the patch lives only in the worker process memory.
On Ada/Blackwell the native cubins exist, so the patch is a no-op. RTX 20/40/50
code paths are selected dynamically; only sm_86 hardware was available to test
here (RTX 3090).

### Verified on this machine (RTX 3090, 24 GB, compute 8.6, driver 621.47)

- `[fg] CreateFeature failed 0xBAD00002` before the fix; after the fix:
- `[fg] Init_Ext -> 0x00000001`
- `[fg] 2x enabled at 1920x1080, format=28; flat depth and estimated motion (experimental)`
- `[fg] displayed 69.3 FPS (real + generated, 2x); experimental flat-depth guides`
- combined NR + FG: `[pure] direct feature 18 ready: 1248x702 preset=0 result=0x00000001`
  and per-pass `PPRM: passes 2+ get style 1, ...` / `PAAP ok=1` with 2 NR passes.

### Tested feature matrix (Rust rewrite, 360 Hz 1920x1080 monitor + RTX 3090)

- Baseline NR + FG ×2: `[fg] 2x enabled`, displayed ~48 FPS from a 24 FPS desktop.
- FG ×3 with NR off (`BYPASS`): `[fg] displayed ~68 FPS (3x)`.
- FG Lite: `[fg] ... lite (preset C)`.
- **FG matched to the display**: ceiling ×6, ×4, ×2 all pick the ceiling on a
  360 Hz display for a ~24 fps source (×6 gives ~95-100 FPS displayed; ×4 gives
  ~80-84 FPS). Live lowering ×6 → ×4 → ×2 switches the worker immediately
  (`[fg] UI: on, 4x` / `[rs] FG matched to the display: x4 ...`) and the UI hint
  updates; toggling match off goes back to the chosen step.
- **Protect the interface in FG**: `GRAY` mapping created and accepted
  (`[video] GRAY OK (320x180)`); UIRC rectangles reach the worker
  (`[fg] interface protection: N rectangle(s)`); toggling off sends the final
  empty list and stops.
- NR passes 1–4 + per-pass params (`PPRM`/`PAAP`): RNSZ builds the cascade
  (`NR cascade built: asked=3 effective=3 allocated=3`), and at 1:1 work size
  the worker reports the known "lower the processing resolution" guidance.
- Resolution slider (`work_scale` 1.0 → 0.45): worker restarts and builds
  `864x486`, NR passes 2 becomes `effective=2`.
- Camera/colour (`LENS`/`LNAK`): all fields logged on, live profile switches via
  `RNSZ`; frame limit custom 15 caps source to ~15 fps and FG ×2 displays ~30.
- Overlay: zero DDA resets, z-guard stays `hud-on-top`/client-owned, tray icon
  and taskbar helper window created, no flicker or black screen.
- **Scrolling and Settings page**: wheel scroll and scrollbar drag verified on
  the main page (fold-outs, Saved presets visible) and on the taller Settings
  tabs; Settings gear opens the four tabs (Capture, Media, Keys, Program), Back
  returns to the main page. Verified live dark theme switch, Process priority
  persisted (`above_normal` applied to the UI and worker), and rebinding the
  NR toggle hotkey to `F10` — the new key persisted in `config.json` and toggled
  NR (`[rs] NR toggled OFF/ON`) while the overlay was not foreground.
- **Reflex 2 low-latency tile**: enabled in a test config, the worker started
  with `[gpu] command queue priority high` and `[gpu] GPU scheduling priority
  high` (class read back `4`), completed `DDA1` capture and delivered frames
  normally. The tile is in the main status row next to Boost and in the compact
  bar.
- **Black-screen fix (after Reflex 2)**: the HUD overlay now verifies its
  layered colour-key attributes every frame and re-applies
  `SetLayeredWindowAttributes(magenta, LWA_COLORKEY|LWA_ALPHA)` if winit/DWM
  cleared them; `SetWindowDisplayAffinity` is only cached after a successful
  call (so the HUD cannot stay visible to the worker's Desktop Duplication),
  and `SWP_FRAMECHANGED` is issued when the overlay ex-style changes.
  Reflex 2 toggling no longer restarts the worker. Physical-output checks
  with the diagnostic `NS_FG_ALLOW_CAPTURE=1` worker capture override showed
  normal processed frames (not black) at startup, with NR on/off, FG ×2/×6 and
  with Reflex 2 high-priority worker scheduling.
- **Window mode**: pressing `Num5` over a window switched the worker from `DDA1`
  to `WGCW` (`[wgc] capturing window ...`, `[rs] WGCW ok: 1920x1080 (single
  window ...)`), frames kept arriving, and pressing `Num5` again returned to
  fullscreen `DDA1`. The Source → Window mode picker rendered the title-sorted
  window list with frame sizes and Back/Refresh buttons; the list/select/borderless
  paths use the same `select_window_target`/`set_borderless` routines as the
  hotkey path.

## Rust rewrite structure

```
neuralscreen-rs/
  Cargo.toml                      workspace: ns_fg_patch + neuralscreen
  crates/ns_fg_patch/             cdylib: nvapi QI hook + fatbin->local-SM patcher
  crates/neuralscreen/
    src/main.rs                   CLI, app_dir/config resolution, eframe startup
    src/config.rs                 config.json compatibility, profiles, presets,
                                  menu state, lens/colour, per-pass parameters,
                                  all settings-page keys (capture, media, hotkeys,
                                  program/appearance)
    src/protocol.rs               worker binary protocol pack/unpack (FRM1/OUT1,
                                  RNSZ/PPRM/LENS/GRAY/UIRC, WGCW/WGAK)
    src/engine.rs                 worker spawn, DLL injection, handshake, frame loop,
                                  RNSZ/PPRM/LENS/GRAY/UIRC live updates, split flag,
                                  FG match-display chooser, FG auto-off, stderr parser
    src/fg_auto.rs                port of app/fg_auto.py: best_multiplier, Chooser,
                                  refresh_hz (MonitorFromWindow + EnumDisplaySettingsW)
    src/ui_protect.rs             port of app/ui_protect.py: tiled still-interface
                                  detector and rectangle merging for UIRC
    src/ui.rs                     original-style custom-painted egui overlay
                                  (IBM Plex fonts, themes, layout, input, alerts)
    src/taskbar.rs                taskbar helper window + system tray icon/menu
    src/winutil.rs                DLL injection, job object, layered chroma-key
                                  overlay window, WndProc hit-testing, z-guard,
                                  window enumeration/focus helpers, borderless frame
    src/hotkeys.rs                global hotkeys, remappable bindings + polling fallback
```

Build from source (Rust 1.100+, MSVC toolchain on Windows):

```powershell
cd neuralscreen-rs
cargo build --workspace --release
# then copy target\release\NeuralScreenRust.exe, target\release\ns_fg_patch.dll
# and the fonts\ folder into a folder containing the original native\ directory
# and config files.
```

The frontend uses eframe/egui 0.32 (glow) on a full-screen layered window
(`WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`, plus `WS_EX_TRANSPARENT`
when the menu is closed) with a magenta chroma key and `GetWindowDisplayAffinity`
`WDA_EXCLUDEFROMCAPTURE` (unless `NS_RS_ALLOW_CAPTURE=1`). It never calls
`SetForegroundWindow` or `SetWindowRgn`; clicks outside the panel return
`HTTRANSPARENT` and `WM_MOUSEACTIVATE` returns `MA_NOACTIVATE`, which avoids the
DWM full-screen optimisations that caused Desktop Duplication resets. The HWND is
published to the worker as `NS_HUD_HWND`, so the worker presents its picture
below the panel. A z-guard ported from `display.py` checks the topmost real
window every 15 ticks and logs `[z] hud-on-top` / `picture-above-hud` /
`foreign-above-hud` / `nothing-covers`, without fighting the worker for z-order.
The taskbar helper window and tray icon are created by `taskbar.rs` (left click
toggles the menu, right click opens Open/Close menu, NR, FG and Quit).

## Known limitations / differences from the original Python frontend

This rewrite focuses on the core NR + Frame Generation pipeline, the RTX 20–50
FG fix and a faithful main overlay menu. The following original features are not
implemented yet in this frontend:

- recording, screenshots, file conversion, Spout output, HDR capture and audio
  recording: the **Settings page is implemented and every option is editable
  and persisted**, and live options (theme, frame counter, notifications,
  process priority, autostart, hotkeys/rebinding, tray flags) are applied; the
  capture/encode worker backends for Recording, Screenshot, Convert, Spout, HDR
  and audio recording still give an alert instead of encoding. **One-window
  mode (WGCW single-window capture), the window picker, borderless full-monitor
  toggle and follow-focused-window ARE implemented.** The taskbar/tray helper
  IS implemented;
- the Python frontend's full 12-language i18n: the Language selector persists
  all 12 choices, but the overlay strings are currently English only;
- CPU/shared-memory pixel path (`capture_in_worker: false` or
  `worker_present: false` is rejected with a clear error; the app always uses the
  worker's DDA capture + worker overlay presentation, which is the original
  default and required for the tested FG path);
- `NS_NR_PREFER_BYO=1` with the 310.9.16 NR runtime falls back to bundled 310.8
  on Ampere as in the original; NR passes, per-pass parameter sets and live RNSZ
  resizing are supported.

Bundled `native\` files are NVIDIA/proprietary components from the user's
NeuralScreen v2.7.3 copy and remain subject to their original licenses; they are
included here only to make this local rewrite directly runnable.
