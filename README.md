<p align="center"><img src="packaging/logo.svg" alt="Stepper" width="380"></p>

# Stepper

A very fast 3D viewer for macOS and Windows: open or drop a **STEP** (`.step`, `.stp`), **Parasolid** (`.x_t`), **glTF binary** (`.glb`), **STL** (`.stl`) or **Blender** (`.blend`) model, or a **DXF** drawing (`.dxf`), and see it in 3D. It is written in Rust, from the parser to the renderer (Metal on macOS, DirectX 12 on Windows).

**[Download it](https://daisy.express/stepper/)**, or **[open a file online](https://daisy.express/stepper/online/)** without installing anything. Stepper is made by [DaisyAI](https://daisy.express/).

## Install

Downloads are on the [Releases](https://github.com/saoron/stepper/releases) page.

**macOS** (12 or later, Apple silicon or Intel): open `Stepper-<version>-macOS.dmg` and drag Stepper to Applications. From 0.2.0 the app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): unzip `Stepper-<version>-Windows-x64.zip` and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. The first time it runs from a folder of its own, Stepper offers to become the default app for its file types: it opens Windows Settings, where you pick it. It asks only once; later, right-click a file and choose **Open with › Choose another app**.

Stepper opens in a window that fills the screen.

## Build and run

```sh
cargo run --release -p stepper -- path/to/model.step   # run directly
scripts/bundle.sh                                     # build dist/Stepper.app
scripts/release.sh                                    # macOS .dmg/.zip and Windows .zip
open dist/Stepper.app                                 # or double-click a .step in Finder
```

The toolchain is pinned in `rust-toolchain.toml`; rustup installs it automatically.

The Windows build is cross-compiled from a Mac with MinGW-w64 (`brew install mingw-w64`):

```sh
rustup target add x86_64-pc-windows-gnu
cargo build --release -p stepper --target x86_64-pc-windows-gnu
```

On Windows itself, `cargo build --release -p stepper` works with the usual MSVC toolchain.

### In the browser

The file readers also compile to WebAssembly (`crates/web`), which is how [Stepper online](https://daisy.express/stepper/online/) opens files without uploading them:

```sh
rustup target add wasm32-wasip1
scripts/web.sh            # builds dist/stepper.wasm
```

Browsers give it one thread, so an 84 MB STEP board loads in about 0.5 s there, against 50 ms in the app. The page itself (WebGL) is in the Daisy repository.

### Releases

GitHub Actions (`.github/workflows/build.yml`) builds and tests every push on Windows and macOS. It renders `testdata/stairs.step`, `testdata/drawing.dxf`, `testdata/assembly-meshopt.glb`, `testdata/solids-binary.stl` and `testdata/assembly-53.blend` in the window, and the GLB through `stepper --mcp`, and keeps the screenshots. The macOS app is signed and notarized with the Developer ID in the repository secrets.

To release:

1. Set the version in `Cargo.toml` and "What's new" in `packaging/release-notes.md`, and push them on a branch.
2. Run the workflow on it: `gh workflow run build.yml --ref <branch>`.
3. When it passes, move `main` to that commit and push the tag `vX.Y.Z`. The release gets the DMG, the macOS zip and the Windows zip which that run built and tested. Without a passing run of the same commit, the tag builds its own.

To try steps 2 and 3 without publishing, run the workflow a second time with `-f rehearse=true`. `scripts/release.sh` builds the packages on a Mac (see the comments at its top for the signing settings).

## Using it

The keys are shown the Mac way. On Windows, use Ctrl for ⌘ (redo is Ctrl+Y). The mouse wheel and touchpad scrolling zoom. Names, icons, the middle mouse button and the view keys follow SolidWorks.

| Action | Mouse / trackpad | Keys |
|---|---|---|
| Rotate | middle-drag, left-drag, two-finger scroll | arrows; ⇧ for 90° |
| Pan | ⌃ + middle-drag, right-drag, ⇧ + two-finger scroll | ⌘ + arrows |
| Zoom (to cursor) | wheel, ⇧ + middle-drag, pinch, ⌘ + two-finger scroll | Z out, ⇧Z in |
| Roll | trackpad rotate | |
| Zoom to fit | double-click (left or middle), double-tap | F, Space |
| Standard views | view cube (click a face, edge or corner; drag to orbit), toolbar | 1 Front, 2 Back, 3 Left, 4 Right, 5 Top, 6 Bottom, 7 or 0 Iso (⌃ is optional) |
| Select part | click (or in the tree) | Esc clears |
| Hide / isolate a part | right-click or ⌃-click it (in the view or the tree) | |
| Hide selected / show all | tree eye icon, right-click menu | H / ⇧H |
| Hidden parts as see-through outlines, or gone | toolbar | G |
| Undo / redo hide, isolate, show all | toolbar, right-click menu | ⌘Z / ⇧⌘Z (or ⌃Z / ⇧⌃Z) |
| Explode | toolbar slider; all directions or along X / Y / Z | |
| Section view (cut the model open) | toolbar; then the panel on the left, or the arrows in the view | S; ↩ accepts, Esc cancels |
| Edges on/off, perspective/ortho | toolbar | E, P |
| Open | drop a file, toolbar | ⌘O |

### Section view

Press S (or the toolbar button) to cut the model open and see inside. The settings take the place of the tree:

- **Section 1** cuts along the Front, Top or Right plane. The side facing you is removed; the arrows button reverses it.
- Move the plane by dragging its arrow in the view, with the slider, or by typing its offset from the origin in millimetres.
- Tick **Section 2** and **Section 3** to remove only the corner the planes share, which leaves a quarter or an eighth cut out.
- The check mark keeps the section and brings the tree back; the cross cancels. To change it later, right-click in the view and choose **Section View Properties**. The toolbar button switches the section off.

Cut parts are filled in their own colour, hatched and outlined, and can be clicked like any other face. Only closed solids are filled: surface models, and bodies with a large face missing, show their inside instead. Where the status bar reports skipped faces, thin stray marks can also appear on a cut.

### Updates

Stepper asks GitHub for its latest release when it is opened, at most once an hour. When there is a newer one, **Update** appears in the toolbar. One click downloads and installs it in the background, then restarts Stepper with the same file and view. If the new version does not start, the old one is put back.

The download must match the checksum GitHub lists and, on macOS, be signed by the same developer. The **Check for updates** button in the toolbar (on macOS also in the Stepper menu) checks at once, and its window has a switch to turn automatic checks off. Versions up to 0.7.0 cannot update themselves: download the next one by hand.

### Germanium windows

A part named as germanium (`Ge` or `germanium` as a word in its name, such as `Ge window`) is drawn as a coated infrared window in a photo studio: a tinted mirror that catches large round lights, near black where it catches none, with the lens faintly visible behind it. The glare moves across the glass as the model turns.

- **Blender files** bring their own glare: the coating's colours from the glass material, and the light cards (flat objects with an Emission material) where the file has them. From the file's camera it is the glare of a Blender render.
- **Other files** give only the part's colour. The coating is derived from it, and the lights are Stepper's own.
- The lights turn with you as you orbit, as if the model stood on a turntable, so there is glare from every side.

It is for looks only, not an optical simulation.

### DXF drawings

- **Files:** ASCII and binary DXF, from R12 on. Units come from `$INSUNITS` (a drawing without units is read as millimetres).
- **Tree:** each layer is a tree node, with a node under it for each block reference. Layers that are off or frozen are listed but start hidden: click the eye to show them.
- **View:** a flat drawing opens from the top, in orthographic, on a light sheet, and the usual hide, isolate and select work on layers and blocks. A drawing with 3D content (3D faces, meshes) opens like a model.
- **Drawn:**
  - Lines, arcs, circles, ellipses, splines, and polylines with bulges and widths.
  - SOLID and TRACE, 3D faces, polyface, polygon and MESH surfaces.
  - Hatches: solid, gradient (drawn solid) and pattern hatches.
  - TEXT and MTEXT.
  - Blocks, with attributes and arrays.
  - Dimensions, through the block the CAD program saved with them.
  - Leader lines, without arrowheads.
- **Colours:** layer, ACI and true colours, and BYLAYER / BYBLOCK. White and near-white are drawn dark so they show on the sheet.
- **Not drawn:**
  - Linetypes: dashed lines are drawn solid.
  - Lineweights.
  - Raster images and OLE objects.
  - ACIS solids and regions (3DSOLID, REGION, BODY).
  - Proxy entities and points.
  - `stepper-bench -v file.dxf` lists what a file holds that was not drawn.
- **Text:** all text uses one built-in font, so widths can differ a little from the CAD program's SHX or TrueType fonts.

Hidden parts stay in view as faint, see-through ghosts, most visible along their outline, so you can still see where they sit. They can't be picked. Press G (or the toolbar button) to make hidden parts disappear completely instead. A drawing's hidden layers always disappear, and so does what a Blender file itself hides.

### glTF (GLB) models

- **Files:** binary glTF 2.0 (`.glb`), which KiCad, Blender and many CAD and mesh tools export. A `.gltf` with separate `.bin` files is not read yet.
- **Units and axes:** glTF is in metres with Y up, so the model is scaled to millimetres and turned Z-up like the other formats. A file whose root says `"daisyZUp": true` in its extras is already Z-up and in millimetres, and `"units"` in the extras (`mm`, `cm`, `m`, `in`, `ft`) is honoured.
- **Tree:** the node hierarchy, named after the nodes (or their meshes). Nodes hidden in the file (`KHR_node_visibility`) start hidden.
- **Drawn:**
  - Triangles, strips and fans, with their normals, or flat-shaded when a mesh has none.
  - Lines, line loops and line strips.
  - Material base colours, vertex colours (`COLOR_0`) and transparency (`BLEND`; `MASK` drops what it cuts away).
  - Sparse accessors, `KHR_mesh_quantization`, `EXT_mesh_gpu_instancing`.
  - Meshopt-compressed files (`EXT_meshopt_compression` and `KHR_meshopt_compression`), decoded in parallel.
- **Edges:** a mesh has no B-rep edges, so the Edges toggle draws feature edges: open borders, and creases where the shading normal turns by more than about 8° (30° for meshes without normals).
- **Not drawn:** textures, points, skins, morph targets and animation. Draco-compressed files are refused with a message. `stepper-bench -v file.glb` lists what was skipped.

### STL models

- **Files:** ASCII and binary. The kind is told from the content, so a binary file whose header starts with `solid` opens too.
- **Units and axes:** STL records neither, so the numbers are taken as millimetres, Z-up.
- **Tree:** one node named after the file. An ASCII file with several solids gets a node for each.
- **Drawn:** triangles, shaded flat. Facet colours in binary files are read in the Materialise Magics and VisCAM / SolidView layouts.
- **Edges:** feature edges, as for glTF: open borders, and creases of more than about 30°.
- **Damaged files:** facets that cannot be read are skipped, and a binary file that is cut short shows what it has. `stepper-bench -v file.stl` lists the warnings.

### Blender models

- **Files:** `.blend` files, compressed or not, tested with ones saved by Blender 3.4, 4.0, 4.3 and 5.3. Blender does not need to be installed.
- **Units and axes:** the scene's unit scale gives millimetres. Blender is Z-up already.
- **View:** the model opens from the direction and with the lens of the scene's camera, fitted to the window.
- **Tree:** the collections and objects of the scene that was open when the file was saved, with children under their parents. Collection instances are placed.
- **Drawn:** meshes, with Blender's smooth and flat faces, sharp edges and Auto Smooth. Each material gives one colour: its shader's base colour and alpha, or its viewport colour where a texture or a mix of shaders makes the colour.
- **Hidden at first:** what is hidden or excluded in the file, objects shown only as wires or bounds, and objects set up only for rendering, such as backdrops and light cards: those with Camera, Diffuse, Glossy or Transmission switched off under Ray Visibility.
- **Modifiers are not applied**, apart from Smooth by Angle: only Blender can run them. Apply them in Blender, or export a GLB, to see their result.
- **Not drawn:** curves, text, hair, textures, custom normals, poses and objects linked from other files. `stepper-bench -v file.blend` lists what was left out.

## AI agents (MCP)

`stepper --mcp` runs Stepper as a [Model Context Protocol](https://modelcontextprotocol.io) server on stdio, without a window. An AI agent can then open, inspect and render CAD files with Stepper's own loaders and renderer, and see the images. Files stay loaded and the GPU stays set up between calls, so after the first load of a file a call takes milliseconds.

To set it up, open the settings menu in Stepper's toolbar and choose **Install MCP for AI agents…**. It lists the agents found on the computer (Claude Code, Claude Desktop, Codex and Cursor), each with an Install button, and can copy the settings for any other agent. Restart the agent afterwards. If you move Stepper later, install again from its new place.

Or, by hand, add it to Claude Code for all your projects:

```sh
# macOS
claude mcp add --scope user stepper -- /Applications/Stepper.app/Contents/MacOS/stepper --mcp
# Windows
claude mcp add --scope user stepper -- C:\path\to\Stepper.exe --mcp
```

Other clients take the same command and argument in their settings, for example:

```json
{ "mcpServers": { "stepper": { "command": "/Applications/Stepper.app/Contents/MacOS/stepper", "args": ["--mcp"] } } }
```

The tools:

- **`inspect`**: the format, counts, overall size and warnings, and the assembly tree with each node's id, name, instance count and bounding box in millimetres. `filter` searches names; `node` and `depth` list one branch of a big tree.
- **`render`**: PNG images, drawn as the viewer draws them, with the X/Y/Z triad.
  - One image per view: `view`, or `views` for several in one call (`["front", "top", "iso"]`, or directions such as `[1, -1, 1]`). `camera` is the view of a Blender file's own camera.
  - `show_only`, `show`, `hide`, `highlight` and `frame` take node ids or names (whole names, any case, `*` and `?` as wildcards).
  - Hidden parts stay as ghosts unless `ghosts` is false. Also `explode`, `section`, `projection`, `edges`, `axes`, `width` and `height`.
  - `save_to` also writes the PNG to a file.
  - The text result gives each image's view direction and screen axes, and lists any selector that matched nothing.
- **`pick`**: the part at each of some pixels of the last render, with the 3D point hit and the part's bounding box.

The server reads only the files it is asked for, and writes only `save_to` images. It serves clients of MCP revisions 2024-11-05 to 2025-11-25 (which open with `initialize`) and of 2026-07-28 (`server/discover`, and the version in each request's `_meta`).

## Layout

| Crate | What |
|---|---|
| `crates/kernel` | B-rep IR, NURBS, curves and surfaces, tessellator, feature edges of meshes |
| `crates/step` | parallel STEP (AP203/214/242) reader |
| `crates/xt` | Parasolid XT text reader |
| `crates/dxf` | DXF reader (ASCII and binary) and drawing builder: layers, blocks, hatches, text |
| `crates/gltf` | GLB reader: node tree, materials, meshopt decoding |
| `crates/stl` | STL reader (ASCII and binary): solids, facet colours |
| `crates/blend` | Blender reader: collections, objects, meshes, material colours |
| `crates/loader` | format detection, tessellation, scene flattening |
| `crates/app` | the viewer (winit + wgpu on Metal / DirectX 12 + egui), and its MCP server (`stepper --mcp`) |
| `crates/web` | the loaders as a WebAssembly module, for Stepper online |
| `crates/cli` | `stepper-bench` headless loader and benchmark |

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for design decisions and measurements.

## Brand

The logo and palette live in `packaging/`: `logo.svg` (mark and wordmark) and `mark.svg` (mark only). `python3 packaging/make_assets.py` renders the app icon (`packaging/icon.png`) and the in-app images (`crates/app/assets/`) from them; it needs `rsvg-convert` and Pillow. The UI look (colors, white cards) is in `crates/app/src/theme.rs`, the viewport backgrounds in `crates/app/src/brand.rs`.

The disk image's "Drag Stepper to Applications" window is in `packaging/dmg/`, made by `packaging/make_dmg_layout.py` and packed by `scripts/dmg.sh`.

## License

Stepper is open source under the [MIT License](LICENSE). You can use, change, share and sell it, including in commercial and closed-source products.

**If you copy it, credit it:** keep the copyright notice and the license text with any copy of Stepper or substantial part of its code. For example:

> Includes code from [Stepper](https://github.com/saoron/stepper), Copyright (c) 2026 Yossi Neiman, MIT License.

Code derived from other projects is listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
