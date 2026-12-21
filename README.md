<p align="center"><img src="packaging/logo.svg" alt="Stepper" width="380"></p>

# Stepper

A very fast 3D viewer for macOS: open or drop a **STEP** (`.step`, `.stp`) or **Parasolid** (`.x_t`) file and see it in 3D. It is written in Rust, from the parser to the Metal renderer.

## Install

Download `Stepper-<version>-macOS.dmg` from [Releases](https://github.com/saoron/stepper/releases), open it and drag Stepper to Applications. It runs on macOS 12 or later, on Apple silicon and Intel Macs.

The app is not notarized yet, so macOS blocks it the first time. To open it, try it once, then go to System Settings › Privacy & Security and click **Open Anyway**. Alternatively, run `xattr -dr com.apple.quarantine /Applications/Stepper.app`.

## Build and run

```sh
cargo run --release -p stepper -- path/to/model.step   # run directly
scripts/bundle.sh                                     # build dist/Stepper.app
scripts/release.sh                                    # universal app, .dmg and .zip
open dist/Stepper.app                                 # or double-click a .step in Finder
```

The toolchain is pinned in `rust-toolchain.toml`; rustup installs it automatically.

## Using it

| Action | Mouse / trackpad | Keys |
|---|---|---|
| Orbit | left-drag, two-finger scroll | |
| Pan | right/middle-drag, ⇧ + two-finger scroll | |
| Zoom (to cursor) | wheel, pinch, ⌘ + two-finger scroll | |
| Roll | trackpad rotate | |
| Fit all | double-click, double-tap | F, Space |
| Standard views | view cube (click a face, edge or corner; drag to orbit), toolbar | 0 Iso, 1 Front, 2 Back, 3 Left, 4 Right, 5 Top, 6 Bottom |
| Select part | click (or in the tree) | Esc clears |
| Hide / isolate a part | right-click or ⌃-click it (in the view or the tree) | |
| Hide selected / show all | tree eye icon, right-click menu | H / ⇧H |
| Undo / redo hide, isolate, show all | toolbar, right-click menu | ⌘Z / ⇧⌘Z (or ⌃Z / ⇧⌃Z) |
| Explode | toolbar slider; all directions or along X / Y / Z | |
| Edges on/off, perspective/ortho | toolbar | E, P |
| Open | drop a file, toolbar | ⌘O |

## Layout

| Crate | What |
|---|---|
| `crates/kernel` | B-rep IR, NURBS, curves and surfaces, tessellator |
| `crates/step` | parallel STEP (AP203/214/242) reader |
| `crates/xt` | Parasolid XT text reader |
| `crates/loader` | format detection, tessellation, scene flattening |
| `crates/app` | the viewer (winit + wgpu/Metal + egui) |
| `crates/cli` | `stepper-bench` headless loader and benchmark |

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for design decisions and measurements.

## Brand

The logo and palette live in `packaging/`: `logo.svg` (mark and wordmark) and `mark.svg` (mark only). `python3 packaging/make_assets.py` renders the app icon (`packaging/icon.png`) and the in-app images (`crates/app/assets/`) from them; it needs `rsvg-convert` and Pillow. The UI palette is in `crates/app/src/brand.rs`.
